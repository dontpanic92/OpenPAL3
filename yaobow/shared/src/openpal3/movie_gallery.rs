use std::io;
use std::path::{Path, PathBuf};

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use mini_fs::MiniFs;
use serde::{Deserialize, Serialize};

use super::comdef::{IPal3MovieGallery, IPal3MovieGalleryImpl};
use crate::ydirs;

// Original PAL3 movie catalog (0x5955dc / 0x5b0efc).
pub const MOVIES: [&str; 52] = [
    "Pal3op", "1A", "1C", "1K", "1N", "2E", "2M1", "2M2", "3F", "3H", "3L", "4G", "4O1", "4O2",
    "5F", "6G1", "6G2", "6G3", "7C", "7L", "9E", "9I", "10A", "10F", "11G", "11J", "12E", "12F",
    "13D", "13I1", "13I2", "13I3", "13J", "14D", "14I1", "14I2", "14K", "14L", "15B1", "15B2",
    "15C1", "15C2", "15F", "15G", "15H1", "15H2", "END1", "END2", "END3", "END4", "END5", "END",
];

// Original PAL3A movie catalog (PAL3Aunpacked.exe 0x5b0634, 30 entries).
pub const PAL3A_MOVIES: [&str; 30] = [
    "PAL3A", "1C", "1E", "2E", "4H", "5J", "6G", "7N", "9G", "9J1", "9J2", "10I", "10M", "13E",
    "14I", "14L", "15H", "17D", "17F", "17M", "18C", "19F1", "19F2", "19F3", "19H1", "19H2",
    "END1", "END2", "END3", "END",
];

pub fn movies_for_game(game: crate::GameType) -> &'static [&'static str] {
    match game {
        crate::GameType::PAL3 => &MOVIES,
        crate::GameType::PAL3A => &PAL3A_MOVIES,
        _ => &[],
    }
}

#[derive(Default, Deserialize, Serialize)]
pub struct MovieUnlocks {
    // Same bit ordering as the original MOVIE_A / MOVIE_B registry DWORDs.
    masks: [u32; 2],
}

impl MovieUnlocks {
    pub fn path() -> PathBuf {
        Self::path_for_game(crate::GameType::PAL3)
    }

    pub fn path_for_game(game: crate::GameType) -> PathBuf {
        ydirs::save_dir().join(game.app_name()).join("movies.json")
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match crate::storage::read(path) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn unlocked(&self, index: i32) -> bool {
        self.unlocked_in(index, MOVIES.len())
    }

    pub fn unlocked_in(&self, index: i32, catalog_len: usize) -> bool {
        usize::try_from(index)
            .ok()
            .filter(|&i| i < catalog_len)
            .is_some_and(|i| self.masks[i / 32] & (1 << (i % 32)) != 0)
    }

    #[cfg(test)]
    fn record(path: &Path, name: &str) -> anyhow::Result<()> {
        Self::record_in(path, name, &MOVIES)
    }

    fn record_in(path: &Path, name: &str, catalog: &[&str]) -> anyhow::Result<()> {
        let Some(index) = catalog
            .iter()
            .position(|movie| movie.eq_ignore_ascii_case(name))
        else {
            return Ok(());
        };
        let mut progress = Self::load(path)?;
        if progress.unlocked_in(index as i32, catalog.len()) {
            return Ok(());
        }
        progress.masks[index / 32] |= 1 << (index % 32);
        crate::storage::create_dir_all(path.parent().unwrap())?;
        let temporary = path.with_extension(format!("json.{}.tmp", crate::storage::process_id()));
        crate::storage::write(&temporary, serde_json::to_vec_pretty(&progress)?)?;
        if let Err(error) = crate::storage::rename(&temporary, path) {
            let _ = crate::storage::remove_file(temporary);
            return Err(error.into());
        }
        Ok(())
    }
}

pub fn record_movie(name: &str) {
    record_movie_for_game(crate::GameType::PAL3, name);
}

pub fn record_movie_for_game(game: crate::GameType, name: &str) {
    let catalog = movies_for_game(game);
    if catalog.is_empty() {
        return;
    }
    if let Err(error) = MovieUnlocks::record_in(&MovieUnlocks::path_for_game(game), name, catalog) {
        log::warn!("Cannot save {} movie collection: {error}", game.app_name());
    }
}

pub struct Pal3MovieGallery {
    unlocks: MovieUnlocks,
    titles: Vec<String>,
    catalog_len: usize,
}

ComObject_Pal3MovieGallery!(super::Pal3MovieGallery);

impl Pal3MovieGallery {
    pub fn snapshot(vfs: &MiniFs) -> ComRc<IPal3MovieGallery> {
        Self::snapshot_for_game(crate::GameType::PAL3, vfs)
    }

    pub fn snapshot_for_game(game: crate::GameType, vfs: &MiniFs) -> ComRc<IPal3MovieGallery> {
        let catalog = movies_for_game(game);
        let unlocks =
            MovieUnlocks::load(&MovieUnlocks::path_for_game(game)).unwrap_or_else(|error| {
                log::warn!("Cannot read {} movie collection: {error}", game.app_name());
                MovieUnlocks::default()
            });
        let titles = vfs
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .map(|text| movie_titles(&text, catalog))
            .unwrap_or_else(|error| {
                log::warn!("Cannot read {} movie titles: {error}", game.app_name());
                catalog.iter().map(|name| name.to_string()).collect()
            });
        ComRc::from_object(Self {
            unlocks,
            titles,
            catalog_len: catalog.len(),
        })
    }
}

impl IPal3MovieGalleryImpl for Pal3MovieGallery {
    fn unlocked(&self, index: i32) -> bool {
        self.unlocks.unlocked_in(index, self.catalog_len)
    }

    fn title(&self, index: i32) -> &str {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.titles.get(i))
            .map(String::as_str)
            .unwrap_or("")
    }
}

fn movie_titles(text: &str, catalog: &[&str]) -> Vec<String> {
    let mut titles: Vec<_> = catalog.iter().map(|name| name.to_string()).collect();
    for line in text.lines() {
        let Some((key, value)) = line.trim_start().split_once('$') else {
            continue;
        };
        let Some(index) = key
            .trim()
            .strip_prefix("Lang")
            .and_then(|id| id.parse::<usize>().ok())
            .and_then(|id| id.checked_sub(290))
            .filter(|&i| i < catalog.len())
        else {
            continue;
        };
        let Some((value, _)) = value.split_once('&') else {
            continue;
        };
        titles[index] = value.replace("\\n", "\n");
    }
    titles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_preserves_both_native_masks_across_updates_and_reloads() {
        let dir = std::env::temp_dir().join(format!(
            "pal3-movies-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("movies.json");
        assert!(!MovieUnlocks::load(&path).unwrap().unlocked(0));
        MovieUnlocks::record(&path, "LOGO").unwrap();
        assert!(!path.exists());
        for movie in ["pal3OP", "13i3", "13J", "end"] {
            MovieUnlocks::record(&path, movie).unwrap();
        }
        let progress = MovieUnlocks::load(&path).unwrap();
        assert_eq!(progress.masks, [0x80000001, 0x80001]);
        for index in -1..=52 {
            assert_eq!(progress.unlocked(index), [0, 31, 32, 51].contains(&index));
        }
        let before = std::fs::read(&path).unwrap();
        MovieUnlocks::record(&path, "Pal3op").unwrap();
        assert_eq!(before, std::fs::read(&path).unwrap());
        std::fs::write(&path, b"broken progress").unwrap();
        assert!(MovieUnlocks::record(&path, "1A").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"broken progress");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn pal3a_collection_uses_30_slot_catalog_independently() {
        let dir = std::env::temp_dir().join(format!(
            "pal3a-movies-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("movies.json");
        assert_eq!(PAL3A_MOVIES.len(), 30);
        MovieUnlocks::record_in(&path, "Pal3op", &PAL3A_MOVIES).unwrap();
        assert!(!path.exists());
        for movie in ["pal3a", "19f1", "end"] {
            MovieUnlocks::record_in(&path, movie, &PAL3A_MOVIES).unwrap();
        }
        let progress = MovieUnlocks::load(&path).unwrap();
        assert!(progress.unlocked_in(0, PAL3A_MOVIES.len()));
        assert!(progress.unlocked_in(21, PAL3A_MOVIES.len()));
        assert!(progress.unlocked_in(29, PAL3A_MOVIES.len()));
        assert!(!progress.unlocked_in(1, PAL3A_MOVIES.len()));
        assert!(!progress.unlocked_in(30, PAL3A_MOVIES.len()));
        let titles = movie_titles(
            "Lang290 $opening&\nLang319 $credits&\nLang320 $ignored&",
            &PAL3A_MOVIES,
        );
        assert_eq!(titles.len(), 30);
        assert_eq!(titles[0], "opening");
        assert_eq!(titles[29], "credits");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn titles_use_original_numbered_keys_not_comments_or_line_order() {
        let titles = movie_titles(
            "; Lang290 $comment&\nLang291 $one&\nLang290 $opening&\n\
             Lang340 $first&\nLang340 $last& ; original data has a duplicate\n\
             Lang341 $end\\ncredits&\nLang342 $outside&\nLang292 $unterminated",
            &MOVIES,
        );
        assert_eq!(&titles[..3], ["opening", "one", "1C"]);
        assert_eq!(titles[50], "last");
        assert_eq!(titles[51], "end\ncredits");
    }
}
