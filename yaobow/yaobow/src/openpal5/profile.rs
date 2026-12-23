use std::{
    collections::BTreeSet,
    fs,
    io::{ErrorKind, Read, Seek, SeekFrom},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use shared::GameType;

use super::context::Pal5ScriptContext;

const FIRST_CYCLE: u32 = 1;

fn profile_path(game: GameType, file: &str) -> std::path::PathBuf {
    Pal5ScriptContext::save_slot_path(game, 0).with_file_name(file)
}

fn read_cycle(path: &Path) -> Result<Option<u32>> {
    match fs::read(path) {
        Ok(bytes) => {
            let cycle = serde_json::from_slice(&bytes).context("invalid game cycle")?;
            ensure!(cycle >= FIRST_CYCLE, "game cycle must be positive");
            Ok(Some(cycle))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn read_retail_cycle(path: &Path) -> Result<Option<u32>> {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut word = [0; 4];
    file.read_exact(&mut word)?;
    ensure!(
        u32::from_le_bytes(word) == 4,
        "unsupported global save version"
    );
    // Version 4 stores the cycle after the CG block, option word,
    // counted eight-byte records, and four soundtrack flag arrays.
    file.seek(SeekFrom::Current(0x2c + 4))?;
    file.read_exact(&mut word)?;
    let count = u32::from_le_bytes(word);
    file.seek(SeekFrom::Current(
        i64::from(count) * 8 + (20 + 11 + 8 + 4) * 4,
    ))?;
    file.read_exact(&mut word)?;
    let cycle = i32::from_le_bytes(word);
    ensure!(cycle > 0, "retail game cycle must be positive");
    Ok(Some(cycle as u32))
}

fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("missing profile directory")?;
    fs::create_dir_all(parent)?;
    let staging = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&staging, serde_json::to_vec(value)?)?;
    fs::rename(staging, path)?;
    Ok(())
}

pub(super) fn game_cycle(game: GameType, asset_path: &str) -> u32 {
    let retail_root = (game == GameType::PAL5Q).then(|| Path::new(asset_path));
    game_cycle_at(game, &profile_path(game, "game_cycle.json"), retail_root)
}

fn game_cycle_at(game: GameType, local: &Path, retail_root: Option<&Path>) -> u32 {
    match read_cycle(local) {
        Ok(Some(cycle)) => return cycle,
        Ok(None) => {}
        Err(error) => {
            log::warn!(
                "{}: cannot read game cycle at {}: {error:#}",
                game.app_name(),
                local.display()
            );
            return FIRST_CYCLE;
        }
    }

    if let Some(retail_root) = retail_root {
        let save_dir = retail_root.join("Save");
        for file in ["global.sav", "global_backup.sav"] {
            let path = save_dir.join(file);
            match read_retail_cycle(&path) {
                Ok(Some(cycle)) => return cycle,
                Ok(None) => {}
                Err(error) => log::warn!(
                    "{}: cannot read retail game cycle at {}: {error:#}",
                    game.app_name(),
                    path.display()
                ),
            }
        }
    }
    FIRST_CYCLE
}

fn read_unlocks(path: &Path) -> Result<BTreeSet<u32>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("invalid gallery progress"),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error.into()),
    }
}

fn unlock_at(path: &Path, id: u32) -> Result<()> {
    let mut entries = read_unlocks(path)?;
    if entries.insert(id) {
        write(path, &entries)?;
    }
    Ok(())
}

fn unlock_soundtrack_at(path: &Path, id: u32) -> Result<()> {
    if matches!(id, 151..=170 | 61..=71 | 113..=120 | 221..=224) {
        unlock_at(path, id)?;
    }
    Ok(())
}

pub(super) fn unlocked_soundtrack(game: GameType) -> BTreeSet<u32> {
    let path = profile_path(game, "soundtrack.json");
    read_unlocks(&path).unwrap_or_else(|error| {
        log::warn!(
            "{}: cannot read soundtrack at {}: {error:#}",
            game.app_name(),
            path.display()
        );
        BTreeSet::new()
    })
}

pub(super) fn unlocked_cg(game: GameType) -> BTreeSet<u32> {
    let path = profile_path(game, "cg_replay.json");
    read_unlocks(&path).unwrap_or_else(|error| {
        log::warn!(
            "{}: cannot read CG replay at {}: {error:#}",
            game.app_name(),
            path.display()
        );
        BTreeSet::new()
    })
}

fn unlock_cg_at(path: &Path, id: i32) -> Result<()> {
    if (0..10).contains(&id) {
        unlock_at(path, id as u32)?;
    }
    Ok(())
}

pub(super) fn unlock_cg(game: GameType, id: i32) {
    let path = profile_path(game, "cg_replay.json");
    if let Err(error) = unlock_cg_at(&path, id) {
        log::error!(
            "{}: cannot unlock CG {id} at {}: {error:#}",
            game.app_name(),
            path.display()
        );
    }
}

pub(super) fn unlock_soundtrack(game: GameType, id: u32) {
    let path = profile_path(game, "soundtrack.json");
    if let Err(error) = unlock_soundtrack_at(&path, id) {
        log::error!(
            "{}: cannot unlock track {id} at {}: {error:#}",
            game.app_name(),
            path.display()
        );
    }
}

impl Pal5ScriptContext {
    pub(super) fn global_get_game_cycle(&mut self) -> f64 {
        f64::from(self.game_cycle)
    }

    pub(super) fn global_set_game_cycle(&mut self, value: f64) {
        let game = self.game();
        if !(f64::from(FIRST_CYCLE)..=f64::from(u32::MAX)).contains(&value) || value.fract() != 0.0
        {
            log::warn!("{}: invalid game cycle {value}", game.app_name());
            return;
        }

        let cycle = value as u32;
        let path = profile_path(game, "game_cycle.json");
        if let Err(error) = write(&path, &cycle) {
            log::error!(
                "{}: cannot write game cycle to {}: {error:#}",
                game.app_name(),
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

    fn retail_cycle_fixture(cycle: i32) -> Vec<u8> {
        // Two records put the cycle at 0xf4 instead of the empty-list offset 0xe4.
        let mut bytes = vec![0; 0xf8];
        bytes[..4].copy_from_slice(&4u32.to_le_bytes());
        bytes[0x34..0x38].copy_from_slice(&2u32.to_le_bytes());
        bytes[0x38..0x48].fill(0xa5);
        bytes[0xf4..].copy_from_slice(&cycle.to_le_bytes());
        bytes
    }

    #[test]
    fn game_cycle_defaults_to_one_and_survives_profile_reopen() {
        let dir = std::env::temp_dir().join(format!("yaobow-pal5q-profile-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("game_cycle.json");
        assert_eq!(read_cycle(&path).unwrap(), None);
        write(&path, &2).unwrap();
        assert_eq!(read_cycle(&path).unwrap(), Some(2));
        write(&path, &3).unwrap();
        assert_eq!(read_cycle(&path).unwrap(), Some(3));
        fs::write(&path, b"0").unwrap();
        assert!(read_cycle(&path).is_err());
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn retail_cycle_is_read_only_and_used_only_without_local_progress() {
        let dir = std::env::temp_dir().join(format!("yaobow-pal5q-retail-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let save = dir.join("Save");
        fs::create_dir(&save).unwrap();
        let main = save.join("global.sav");
        let backup = save.join("global_backup.sav");
        let local = dir.join("game_cycle.json");

        assert_eq!(
            game_cycle_at(GameType::PAL5Q, &local, Some(&dir)),
            FIRST_CYCLE
        );
        let backup_profile = retail_cycle_fixture(3);
        fs::write(&backup, &backup_profile).unwrap();
        assert_eq!(game_cycle_at(GameType::PAL5Q, &local, Some(&dir)), 3);
        let mut main_profile = retail_cycle_fixture(2);
        fs::write(&main, &main_profile).unwrap();
        assert_eq!(game_cycle_at(GameType::PAL5Q, &local, Some(&dir)), 2);
        assert!(!local.exists());
        assert_eq!(fs::read(&main).unwrap(), main_profile);
        assert_eq!(fs::read(&backup).unwrap(), backup_profile);
        assert_eq!(
            game_cycle(GameType::PAL5, dir.to_str().unwrap()),
            FIRST_CYCLE
        );

        for invalid in [retail_cycle_fixture(0), main_profile[..0xf7].to_vec(), {
            main_profile[..4].copy_from_slice(&3u32.to_le_bytes());
            main_profile
        }] {
            fs::write(&main, invalid).unwrap();
            assert_eq!(game_cycle_at(GameType::PAL5Q, &local, Some(&dir)), 3);
        }
        write(&local, &1).unwrap();
        assert_eq!(game_cycle_at(GameType::PAL5Q, &local, Some(&dir)), 1);

        for path in [main, backup, local] {
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(save).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn soundtrack_persists_only_gallery_tracks_across_reopens() {
        let dir =
            std::env::temp_dir().join(format!("yaobow-pal5q-soundtrack-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("soundtrack.json");
        assert!(read_unlocks(&path).unwrap().is_empty());
        for id in [299, 150, 171, 72, 112, 121, 220, 225] {
            unlock_soundtrack_at(&path, id).unwrap();
        }
        assert!(!path.exists());
        for id in [151, 170, 61, 71, 113, 120, 221, 224, 151] {
            unlock_soundtrack_at(&path, id).unwrap();
        }
        assert_eq!(
            read_unlocks(&path).unwrap(),
            BTreeSet::from([61, 71, 113, 120, 151, 170, 221, 224])
        );
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn cg_unlocks_persist_only_replayable_movies() {
        let dir = std::env::temp_dir().join(format!("yaobow-pal5q-cg-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("cg_replay.json");
        assert!(read_unlocks(&path).unwrap().is_empty());
        for id in [-1, 10, 100] {
            unlock_cg_at(&path, id).unwrap();
        }
        assert!(!path.exists());
        for id in [0, 9, 0] {
            unlock_cg_at(&path, id).unwrap();
        }
        assert_eq!(read_unlocks(&path).unwrap(), BTreeSet::from([0, 9]));
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
