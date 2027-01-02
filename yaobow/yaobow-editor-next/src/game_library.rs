use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use editor_core::{assets::AssetIndex, installation};
use mini_fs::MiniFs;
use serde::{Deserialize, Serialize};
use shared::GameType;

pub fn title_label(title: GameType) -> &'static str {
    match title {
        GameType::PAL3 => "Chinese Paladin 3",
        GameType::PAL3A => "Chinese Paladin 3 Side Story",
        GameType::PAL4 => "Chinese Paladin 4",
        GameType::PAL5 => "Chinese Paladin 5",
        GameType::PAL5Q => "Chinese Paladin 5 Prequel",
        GameType::SWD5 => "Xuan-Yuan Sword 5",
        GameType::SWDHC => "Xuan-Yuan Sword: Clouds of the Han",
        GameType::SWDCF => "Xuan-Yuan Sword: Clouds Faraway",
        _ => title.full_name(),
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct Installation {
    pub root: PathBuf,
    #[serde(with = "title_key")]
    pub title: GameType,
}

mod title_key {
    use super::*;
    use serde::{Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(title: &GameType, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(title.config_key())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<GameType, D::Error> {
        let key = String::deserialize(deserializer)?;
        GameType::from_config_key(&key)
            .filter(|title| {
                title.is_pal3_family()
                    || *title == GameType::PAL4
                    || installation::SELECTABLE_TITLES.contains(title)
            })
            .ok_or_else(|| D::Error::custom(format!("unsupported game title {key}")))
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SavedInstallation {
    Current(Installation),
    Legacy(PathBuf),
}

pub fn settings_path() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("locate the application settings directory")?
        .join("yaobow-editor-next")
        .join("games.json"))
}

pub fn load_games(path: &Path) -> Result<Vec<Installation>> {
    match fs::read(path) {
        Ok(bytes) => {
            let saved: Vec<SavedInstallation> = serde_json::from_slice(&bytes)
                .with_context(|| format!("read game library {}", path.display()))?;
            Ok(saved
                .into_iter()
                .map(|entry| match entry {
                    SavedInstallation::Current(installation) => installation,
                    SavedInstallation::Legacy(root) => Installation {
                        root,
                        title: GameType::PAL4,
                    },
                })
                .collect())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

pub fn save_games(path: &Path, games: &[Installation]) -> Result<()> {
    let dir = path.parent().context("missing settings directory")?;
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut file, games)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(path)
        .with_context(|| format!("save game library {}", path.display()))?;
    Ok(())
}

pub struct GameSession {
    pub installation: Installation,
    pub index: AssetIndex,
    pub warnings: Vec<String>,
}

impl GameSession {
    #[cfg(test)]
    pub fn open(root: &Path) -> Result<(Self, MiniFs)> {
        Self::open_installation(root, None)
    }

    pub fn open_installation(root: &Path, title: Option<GameType>) -> Result<(Self, MiniFs)> {
        let installation::LibraryInstallation {
            root,
            title,
            mounts,
            index,
        } = installation::open_library(root, title)?;
        Ok((
            Self {
                installation: Installation { root, title },
                index,
                warnings: mounts.warnings,
            },
            mounts.vfs,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor_core::assets::{AssetKind, Entry};
    use mini_fs::StoreExt;

    #[test]
    fn game_paths_survive_reloading_settings() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings/games.json");
        assert!(load_games(&path)?.is_empty());
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, r#"["PAL4 安装"]"#)?;
        let mut games = vec![Installation {
            root: PathBuf::from("PAL4 安装"),
            title: GameType::PAL4,
        }];
        assert_eq!(load_games(&path)?, games);
        games.push(Installation {
            root: PathBuf::from("PAL3A"),
            title: GameType::PAL3A,
        });
        save_games(&path, &games)?;
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(saved[0]["title"], "pal4");
        assert_eq!(saved[1]["title"], "pal3a");
        assert_eq!(load_games(&path)?, games);
        fs::write(&path, b"invalid")?;
        assert!(load_games(&path).is_err());
        Ok(())
    }

    #[test]
    fn extracted_install_can_be_reopened_and_unrelated_folder_is_rejected() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("PAL4");
        fs::create_dir_all(root.join("gamedata/script"))?;
        assert!(GameSession::open(&root).is_err());
        fs::write(root.join("gamedata/script/Music.csb"), b"script")?;
        let (game, _) = GameSession::open(&root)?;
        let path = dir.path().join("settings/games.json");
        assert_eq!(game.installation.title, GameType::PAL4);
        save_games(&path, &[game.installation])?;
        let (reopened, _) = GameSession::open(&load_games(&path)?[0].root)?;
        let result = reopened.index.search("music.csb", None);
        assert_eq!(result.len(), 1);
        assert!(
            reopened.index.folders["/gamedata/script"]
                .iter()
                .any(|entry| matches!(entry, Entry::File(id) if *id == result[0]))
        );
        Ok(())
    }

    #[test]
    fn selected_pal5_titles_accept_extracted_data_and_persist_the_choice() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("install");
        fs::create_dir_all(root.join("Config/Data"))?;
        fs::write(root.join("Config/Data/MapInfo.ini"), b"[Map]")?;
        let settings = dir.path().join("games.json");
        for title in [GameType::PAL5, GameType::PAL5Q] {
            let (game, _) = GameSession::open_installation(&root, Some(title))?;
            assert_eq!(game.installation.title, title);
            save_games(&settings, std::slice::from_ref(&game.installation))?;
            assert_eq!(load_games(&settings)?, [game.installation]);
        }
        assert!(GameSession::open_installation(&root, Some(GameType::SWD5)).is_err());
        Ok(())
    }

    #[test]
    fn selected_swd_titles_mount_archives_and_report_corrupt_packages() -> Result<()> {
        use std::io::Read as _;

        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("ACT"))?;
        fs::write(dir.path().join("ACT/00000001.atp"), b"asset index")?;
        fs::create_dir(dir.path().join("Sound"))?;
        let mut sfb = Vec::new();
        sfb.extend(4u32.to_le_bytes()); // Metadata offset
        sfb.extend(1u32.to_le_bytes()); // One entry
        sfb.extend(12u32.to_le_bytes()); // Offset table
        sfb.extend(16u32.to_le_bytes()); // Entry offset
        sfb.extend(3u32.to_le_bytes());
        sfb.extend(b"mp3");
        fs::write(dir.path().join("Sound/Voice.SFB"), sfb)?;
        fs::write(dir.path().join("Sound/broken.fmb"), b"not a package")?;
        let write_member =
            |archive: &str, magic: &[u8], fields: &[u32], name: &[u8]| -> Result<()> {
                let mut bytes = magic.to_vec();
                let size = (fields.len() + 2) * 4 + name.len() + 1;
                bytes.extend((size as u32).to_le_bytes());
                bytes.extend(fields.iter().flat_map(|field| field.to_le_bytes()));
                bytes.extend((name.len() as u32).to_le_bytes());
                bytes.extend(name);
                bytes.push(b'x');
                bytes.extend(1u32.to_le_bytes());
                fs::write(dir.path().join(archive), bytes)?;
                Ok(())
            };
        write_member("ACT/pack.fmb", b"FMB ", &[0, 1, 1, 0, 0], b"model.dff")?;
        write_member(
            "ACT/pack.imd",
            b"IMD ",
            &[0, 7, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0],
            b"texture.dds",
        )?;
        for title in [GameType::SWD5, GameType::SWDHC, GameType::SWDCF] {
            let (game, vfs) = GameSession::open_installation(dir.path(), Some(title))?;
            assert_eq!(game.installation.title, title);
            for (path, expected) in [
                ("/Sound/Voice/0.mp3", b"mp3".as_slice()),
                ("/ACT/Model/model.dff", b"x".as_slice()),
                ("/ACT/Texture/texture.dds", b"x".as_slice()),
            ] {
                let mut data = Vec::new();
                vfs.open(path)?.read_to_end(&mut data)?;
                assert_eq!(data, expected, "{path}");
            }
            assert_eq!(
                game.index
                    .search("voice 0.mp3", Some(AssetKind::Audio))
                    .len(),
                1
            );
            assert!(
                game.warnings
                    .iter()
                    .any(|warning| warning.contains("broken.fmb"))
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires a local PAL4 installation"]
    fn indexes_real_pal4_install() -> Result<()> {
        let path = std::env::var_os("YAOBOW_TEST_PAL4").context("set YAOBOW_TEST_PAL4")?;
        let (game, _) = GameSession::open(Path::new(&path))?;
        let archived = game
            .index
            .assets
            .iter()
            .find(|asset| {
                let relative = &asset.path[1..];
                relative.starts_with("gamedata/") && !game.installation.root.join(relative).exists()
            })
            .context("expected entries from a CPK rather than just loose files")?;
        let settings_dir = tempfile::tempdir()?;
        let settings = settings_dir.path().join("games.json");
        save_games(&settings, std::slice::from_ref(&game.installation))?;
        let (reopened, _) = GameSession::open(&load_games(&settings)?[0].root)?;
        let (parent, _) = archived
            .path
            .rsplit_once('/')
            .context("asset has no parent")?;
        let id = reopened
            .index
            .search(&archived.name, Some(archived.kind))
            .into_iter()
            .find(|&id| reopened.index.assets[id].path == archived.path)
            .context("archived asset not found by search")?;
        assert!(
            reopened.index.folders[parent]
                .iter()
                .any(|entry| matches!(entry, Entry::File(file) if *file == id))
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires local PAL3 and PAL3A installations"]
    fn detects_pal3_family_and_mounts_scene_archives() -> Result<()> {
        use std::io::Read as _;
        for (var, title, atlas) in [
            ("YAOBOW_TEST_PAL3", GameType::PAL3, "ui_opt.tli"),
            ("YAOBOW_TEST_PAL3A", GameType::PAL3A, "uiartist.plug"),
        ] {
            let root = std::env::var_os(var).with_context(|| format!("set {var}"))?;
            let (game, vfs) = GameSession::open(Path::new(&root))?;
            assert_eq!(game.installation.title, title);
            let atlas = game
                .index
                .assets
                .iter()
                .find(|asset| {
                    asset.name.eq_ignore_ascii_case(atlas)
                        && asset.search_key().starts_with("/basedata/basedata/")
                })
                .context("missing atlas")?;
            assert_ne!(vfs.open(&atlas.path)?.read(&mut [0])?, 0);
            let scene = game
                .index
                .assets
                .iter()
                .find(|asset| {
                    asset.search_key().starts_with("/scene/")
                        && asset.search_key().ends_with(".scn")
                        && !game.installation.root.join(&asset.path[1..]).exists()
                })
                .context("missing archived scene")?;
            assert_ne!(vfs.open(&scene.path)?.read(&mut [0])?, 0);
        }
        Ok(())
    }
}
