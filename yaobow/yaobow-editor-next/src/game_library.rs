use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use mini_fs::{EntryKind, LocalFs, MiniFs, Store, StoreExt};
use packfs::{
    cpk::CpkFs, fmb::fmb_fs::FmbFs, imd::imd_fs::ImdFs, memory_file::MemoryFile,
    pkg::pkg_fs::PkgFs, sfb::sfb_fs::SfbFs,
};
use serde::{Deserialize, Serialize};

pub const ROOT: &str = "/";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GameTitle {
    Pal3,
    Pal3a,
    Pal4,
    Pal5,
    Pal5q,
    Swd5,
    Swdhc,
    Swdcf,
}

impl GameTitle {
    pub const SELECTABLE: [Self; 5] = [
        Self::Pal5,
        Self::Pal5q,
        Self::Swd5,
        Self::Swdhc,
        Self::Swdcf,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Pal3 => "Chinese Paladin 3",
            Self::Pal3a => "Chinese Paladin 3 Side Story",
            Self::Pal4 => "Chinese Paladin 4",
            Self::Pal5 => "Chinese Paladin 5",
            Self::Pal5q => "Chinese Paladin 5 Prequel",
            Self::Swd5 => "Xuan-Yuan Sword 5",
            Self::Swdhc => "Xuan-Yuan Sword: Clouds of the Han",
            Self::Swdcf => "Xuan-Yuan Sword: Clouds Faraway",
        }
    }

    fn archives(self) -> &'static [&'static str] {
        match self {
            Self::Pal3 | Self::Pal3a | Self::Pal4 => &["cpk"],
            Self::Pal5 | Self::Pal5q => &["pkg"],
            Self::Swd5 | Self::Swdhc | Self::Swdcf => &["sfb", "fmb", "imd"],
        }
    }

    fn pkg_game(self) -> Option<shared::GameType> {
        match self {
            Self::Pal5 => Some(shared::GameType::PAL5),
            Self::Pal5q => Some(shared::GameType::PAL5Q),
            _ => None,
        }
    }

    fn matches_asset_layout(self, assets: &[Asset]) -> bool {
        match self {
            Self::Pal5 | Self::Pal5q => assets
                .iter()
                .any(|asset| asset.search_key == "/config/data/mapinfo.ini"),
            Self::Swd5 | Self::Swdhc | Self::Swdcf => assets.iter().any(|asset| {
                asset.search_key.strip_prefix("/act/").is_some_and(|name| {
                    name.strip_suffix(".atp").is_some_and(|stem| {
                        stem.len() == 8 && stem.bytes().all(|byte| byte.is_ascii_digit())
                    })
                })
            }),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct Installation {
    pub root: PathBuf,
    pub title: GameTitle,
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
                        title: GameTitle::Pal4,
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssetKind {
    Scene,
    Model,
    Texture,
    Audio,
    Video,
    Script,
    Data,
    Other,
}

impl AssetKind {
    pub const ALL: [Self; 8] = [
        Self::Scene,
        Self::Model,
        Self::Texture,
        Self::Audio,
        Self::Video,
        Self::Script,
        Self::Data,
        Self::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Scene => "Scenes",
            Self::Model => "Models",
            Self::Texture => "Textures",
            Self::Audio => "Audio",
            Self::Video => "Video",
            Self::Script => "Scripts",
            Self::Data => "Data",
            Self::Other => "Other",
        }
    }

    fn classify(name: &str) -> Self {
        let ext = name
            .rsplit_once('.')
            .map(|(_, ext)| ext)
            .unwrap_or_default();
        match ext.to_ascii_lowercase().as_str() {
            "scn" | "nav" | "bsp" | "gob" => Self::Scene,
            "dff" | "anm" | "ifp" | "mv3" | "pol" | "cvd" => Self::Model,
            "tga" | "png" | "dds" | "bmp" | "jpg" | "jpeg" => Self::Texture,
            "mp3" | "smp" | "wav" | "ogg" => Self::Audio,
            "bik" => Self::Video,
            "sce" | "scs" | "csb" | "nod" | "asm" => Self::Script,
            "amf" | "gdb" | "ini" | "txt" | "cfg" | "csv" | "xml" | "json" => Self::Data,
            _ => Self::Other,
        }
    }
}

#[derive(Debug)]
pub struct Asset {
    pub path: String,
    pub name: String,
    pub kind: AssetKind,
    search_key: String,
}

#[derive(Debug)]
pub enum Entry {
    Folder { path: String, name: String },
    File(usize),
}

#[derive(Default)]
struct AssetIndex {
    assets: Vec<Asset>,
    folders: BTreeMap<String, Vec<Entry>>,
}

pub struct GameSession {
    pub installation: Installation,
    pub assets: Vec<Asset>,
    pub folders: BTreeMap<String, Vec<Entry>>,
    pub warnings: Vec<String>,
}

impl GameSession {
    #[cfg(test)]
    pub fn open(root: &Path) -> Result<(Self, MiniFs)> {
        Self::open_installation(root, None)
    }

    pub fn open_installation(root: &Path, title: Option<GameTitle>) -> Result<(Self, MiniFs)> {
        let root = root
            .canonicalize()
            .with_context(|| format!("open installation {}", root.display()))?;
        let title = title.filter(|title| GameTitle::SELECTABLE.contains(title));
        let mut packages = Vec::new();
        if let Some(title) = title {
            collect_packages(&root, title.archives(), &mut packages)?;
        } else {
            Self::collect_cpk_packages(&root, &mut packages)?;
        }
        packages.sort_unstable();

        let mut vfs = MiniFs::new(false).mount(ROOT, LocalFs::new(&root));
        let mut warnings = Vec::new();
        for package in packages {
            let relative = package.strip_prefix(&root)?;
            vfs = mount_package(vfs, relative, &package, title, &mut warnings);
        }
        let AssetIndex { assets, folders } = AssetIndex::read(&vfs, &mut warnings)?;
        let title = match title {
            Some(title) if title.matches_asset_layout(&assets) => Ok(title),
            Some(title) => anyhow::bail!(
                "No recognizable {} data at {}. Choose the game folder, not a subfolder.{}",
                title.name(),
                root.display(),
                warnings.first().map_or_else(String::new, |warning| format!(
                    " Archive warning: {warning}"
                ))
            ),
            None => Self::detect_title(&assets).with_context(|| match warnings.first() {
                Some(warning) => format!("Could not recognize {}. {warning}", root.display()),
                None => format!("Could not recognize {}", root.display()),
            }),
        }?;
        Ok((
            Self {
                installation: Installation { root, title },
                assets,
                folders,
                warnings,
            },
            vfs,
        ))
    }

    fn collect_cpk_packages(root: &Path, packages: &mut Vec<PathBuf>) -> Result<()> {
        let mut has_game_data = false;
        for entry in fs::read_dir(root).with_context(|| format!("list {}", root.display()))? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if ["gamedata", "basedata", "scene", "movie", "music"]
                .iter()
                .any(|dir| name.eq_ignore_ascii_case(dir))
            {
                has_game_data |=
                    name.eq_ignore_ascii_case("gamedata") || name.eq_ignore_ascii_case("basedata");
                collect_packages(&entry.path(), GameTitle::Pal4.archives(), packages)?;
            }
        }
        ensure!(
            has_game_data,
            "Choose a PAL3, PAL3A, or PAL4 installation folder containing basedata or gamedata."
        );
        Ok(())
    }

    fn detect_title(assets: &[Asset]) -> Result<GameTitle> {
        let mut pal3 = false;
        let mut pal3a = false;
        let mut pal4 = false;
        for asset in assets {
            let path = asset.search_key.as_str();
            pal3 |= path == "/basedata/basedata/ui/uilib/ui_opt.tli";
            pal3a |= path == "/basedata/basedata/ui/uiartist.plug";
            pal4 |= path.starts_with("/gamedata/script/") && path.ends_with(".csb");
        }
        match (pal3, pal3a, pal4) {
            (true, false, false) => Ok(GameTitle::Pal3),
            (false, true, false) => Ok(GameTitle::Pal3a),
            (false, false, true) => Ok(GameTitle::Pal4),
            (false, false, false) => anyhow::bail!("No PAL3, PAL3A, or PAL4 assets were found."),
            _ => anyhow::bail!(
                "Assets from more than one game were found. Choose a single installation."
            ),
        }
    }
}

impl AssetIndex {
    fn read(vfs: &MiniFs, warnings: &mut Vec<String>) -> Result<Self> {
        let mut index = Self::default();
        let mut pending = vec![ROOT.to_owned()];
        while let Some(dir) = pending.pop() {
            let mut children = vfs.entries(&dir)?.collect::<io::Result<Vec<_>>>()?;
            children.sort_by_cached_key(|entry| {
                (
                    entry.kind != EntryKind::Dir,
                    entry.name.to_string_lossy().to_lowercase(),
                    entry.name.clone(),
                )
            });
            let mut entries = Vec::new();
            for entry in children {
                // LocalFs names are store-relative; archive names are already basenames.
                let Some(name) = Path::new(&entry.name)
                    .file_name()
                    .and_then(|name| name.to_str())
                else {
                    warnings.push(format!("Skipped a non-Unicode entry under {dir}"));
                    continue;
                };
                let path = format!("{}/{name}", dir.trim_end_matches('/'));
                if entry.kind == EntryKind::Dir {
                    pending.push(path.clone());
                    entries.push(Entry::Folder {
                        path,
                        name: name.to_owned(),
                    });
                } else {
                    entries.push(Entry::File(index.assets.len()));
                    index.assets.push(Asset {
                        search_key: path.to_lowercase(),
                        path,
                        name: name.to_owned(),
                        kind: AssetKind::classify(name),
                    });
                }
            }
            index.folders.insert(dir, entries);
        }
        Ok(index)
    }
}

impl GameSession {
    pub fn search(&self, query: &str, kind: Option<AssetKind>) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        self.assets
            .iter()
            .enumerate()
            .filter(|(_, asset)| {
                kind.is_none_or(|kind| asset.kind == kind)
                    && query
                        .split_whitespace()
                        .all(|term| asset.search_key.contains(term))
            })
            .map(|(id, _)| id)
            .collect()
    }
}

fn collect_packages(dir: &Path, extensions: &[&str], packages: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("list {}", dir.display()))? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            collect_packages(&path, extensions, packages)?;
        } else if kind.is_file()
            && path.extension().is_some_and(|ext| {
                extensions
                    .iter()
                    .any(|candidate| ext.eq_ignore_ascii_case(candidate))
            })
        {
            packages.push(path);
        }
    }
    Ok(())
}

fn mount_package(
    vfs: MiniFs,
    relative: &Path,
    path: &Path,
    title: Option<GameTitle>,
    warnings: &mut Vec<String>,
) -> MiniFs {
    fn mount(
        vfs: MiniFs,
        target: PathBuf,
        store: Result<impl Store<File = MemoryFile> + 'static>,
        relative: &Path,
        warnings: &mut Vec<String>,
    ) -> MiniFs {
        match store {
            Ok(store) => vfs.mount(target, store),
            Err(error) => {
                warnings.push(format!("{}: {error:#}", relative.display()));
                vfs
            }
        }
    }

    let target = Path::new(ROOT).join(relative.with_extension(""));
    let parent = Path::new(ROOT).join(relative.parent().unwrap_or(Path::new("")));
    let extension = relative
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("cpk") => mount(vfs, target, CpkFs::new(path), relative, warnings),
        Some("pkg") => {
            let store = title
                .and_then(GameTitle::pkg_game)
                .and_then(|game| game.pkg_key())
                .context("No package reader configured for the selected title")
                .and_then(|key| PkgFs::new(path, key));
            mount(vfs, target, store, relative, warnings)
        }
        Some("sfb") => mount(vfs, target, SfbFs::create(path), relative, warnings),
        Some("fmb") => mount(
            vfs,
            parent.join("Model"),
            FmbFs::create(path),
            relative,
            warnings,
        ),
        Some("imd") => mount(
            vfs,
            parent.join("Texture"),
            ImdFs::create(path),
            relative,
            warnings,
        ),
        _ => vfs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_and_search_share_asset_ids() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("role"))?;
        fs::write(dir.path().join("role/云天河.DDS"), b"texture")?;
        fs::write(dir.path().join("role/Yun.dff"), b"model")?;
        let vfs = MiniFs::new(false).mount(ROOT, LocalFs::new(dir.path()));
        let mut warnings = Vec::new();
        let AssetIndex { assets, folders } = AssetIndex::read(&vfs, &mut warnings)?;
        let game = GameSession {
            installation: Installation {
                root: dir.path().to_owned(),
                title: GameTitle::Pal4,
            },
            assets,
            folders,
            warnings,
        };
        let hits = game.search("role 云天河 DDS", Some(AssetKind::Texture));
        assert_eq!(hits.len(), 1);
        assert!(
            game.folders["/role"]
                .iter()
                .any(|entry| matches!(entry, Entry::File(id) if *id == hits[0]))
        );
        assert!(game.search("DDS", Some(AssetKind::Model)).is_empty());
        Ok(())
    }

    #[test]
    fn game_paths_survive_reloading_settings() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings/games.json");
        assert!(load_games(&path)?.is_empty());
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, r#"["PAL4 安装"]"#)?;
        let mut games = vec![Installation {
            root: PathBuf::from("PAL4 安装"),
            title: GameTitle::Pal4,
        }];
        assert_eq!(load_games(&path)?, games);
        games.push(Installation {
            root: PathBuf::from("PAL3A"),
            title: GameTitle::Pal3a,
        });
        save_games(&path, &games)?;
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
        assert_eq!(game.installation.title, GameTitle::Pal4);
        save_games(&path, &[game.installation])?;
        let (reopened, _) = GameSession::open(&load_games(&path)?[0].root)?;
        let result = reopened.search("music.csb", None);
        assert_eq!(result.len(), 1);
        assert!(
            reopened.folders["/gamedata/script"]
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
        for title in [GameTitle::Pal5, GameTitle::Pal5q] {
            let (game, _) = GameSession::open_installation(&root, Some(title))?;
            assert_eq!(game.installation.title, title);
            save_games(&settings, std::slice::from_ref(&game.installation))?;
            assert_eq!(load_games(&settings)?, [game.installation]);
        }
        assert!(GameSession::open_installation(&root, Some(GameTitle::Swd5)).is_err());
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
        for title in [GameTitle::Swd5, GameTitle::Swdhc, GameTitle::Swdcf] {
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
            assert_eq!(game.search("voice 0.mp3", Some(AssetKind::Audio)).len(), 1);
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
            .search(&archived.name, Some(archived.kind))
            .into_iter()
            .find(|&id| reopened.assets[id].path == archived.path)
            .context("archived asset not found by search")?;
        assert!(
            reopened.folders[parent]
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
            ("YAOBOW_TEST_PAL3", GameTitle::Pal3, "ui_opt.tli"),
            ("YAOBOW_TEST_PAL3A", GameTitle::Pal3a, "uiartist.plug"),
        ] {
            let root = std::env::var_os(var).with_context(|| format!("set {var}"))?;
            let (game, vfs) = GameSession::open(Path::new(&root))?;
            assert_eq!(game.installation.title, title);
            let atlas = game
                .assets
                .iter()
                .find(|asset| {
                    asset.name.eq_ignore_ascii_case(atlas)
                        && asset.search_key.starts_with("/basedata/basedata/")
                })
                .context("missing atlas")?;
            assert_ne!(vfs.open(&atlas.path)?.read(&mut [0])?, 0);
            let scene = game
                .assets
                .iter()
                .find(|asset| {
                    asset.search_key.starts_with("/scene/")
                        && asset.search_key.ends_with(".scn")
                        && !game.installation.root.join(&asset.path[1..]).exists()
                })
                .context("missing archived scene")?;
            assert_ne!(vfs.open(&scene.path)?.read(&mut [0])?, 0);
        }
        Ok(())
    }
}
