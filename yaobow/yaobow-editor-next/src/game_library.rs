use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use mini_fs::{EntryKind, LocalFs, MiniFs, StoreExt};
use packfs::cpk::CpkFs;

pub const PAL4: &str = "Chinese Paladin 4";
pub const ROOT: &str = "/";

pub fn settings_path() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("locate the application settings directory")?
        .join("yaobow-editor-next")
        .join("games.json"))
}

pub fn load_games(path: &Path) -> Result<Vec<PathBuf>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("read game library {}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

pub fn save_games(path: &Path, games: &[PathBuf]) -> Result<()> {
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
            "dff" | "anm" | "ifp" => Self::Model,
            "tga" | "png" | "dds" | "bmp" | "jpg" | "jpeg" => Self::Texture,
            "mp3" | "wav" | "ogg" => Self::Audio,
            "bik" => Self::Video,
            "sce" | "nod" | "asm" => Self::Script,
            "amf" | "ini" | "txt" | "cfg" | "csv" | "xml" | "json" => Self::Data,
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

pub struct GameSession {
    pub root: PathBuf,
    pub assets: Vec<Asset>,
    pub folders: BTreeMap<String, Vec<Entry>>,
    pub warnings: Vec<String>,
}

impl GameSession {
    pub fn open(root: &Path) -> Result<(Self, MiniFs)> {
        let root = root
            .canonicalize()
            .with_context(|| format!("open installation {}", root.display()))?;
        let data = root.join("gamedata");
        ensure!(
            data.is_dir(),
            "Choose the PAL4 installation folder containing gamedata."
        );
        let mut packages = Vec::new();
        collect_packages(&data, &mut packages)?;
        packages.sort_unstable();

        let mut vfs = MiniFs::new(false).mount(ROOT, LocalFs::new(&root));
        let mut warnings = Vec::new();
        for package in packages {
            let relative = package.strip_prefix(&root)?;
            match CpkFs::new(&package) {
                Ok(store) => {
                    vfs = vfs.mount(Path::new(ROOT).join(relative.with_extension("")), store);
                }
                Err(error) => warnings.push(format!("{}: {error:#}", relative.display())),
            }
        }
        let mut session = Self {
            root,
            assets: Vec::new(),
            folders: BTreeMap::new(),
            warnings,
        };
        session.index(&vfs)?;
        ensure!(
            session.assets.iter().any(|asset| {
                asset.search_key.starts_with("/gamedata/script/")
                    && asset.search_key.ends_with(".csb")
            }),
            "No readable PAL4 script entries were found. {}",
            session
                .warnings
                .first()
                .map(String::as_str)
                .unwrap_or_default()
        );
        Ok((session, vfs))
    }

    fn index(&mut self, vfs: &MiniFs) -> Result<()> {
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
                    self.warnings
                        .push(format!("Skipped a non-Unicode entry under {dir}"));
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
                    entries.push(Entry::File(self.assets.len()));
                    self.assets.push(Asset {
                        search_key: path.to_lowercase(),
                        path,
                        name: name.to_owned(),
                        kind: AssetKind::classify(name),
                    });
                }
            }
            self.folders.insert(dir, entries);
        }
        Ok(())
    }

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

fn collect_packages(dir: &Path, packages: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("list {}", dir.display()))? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            collect_packages(&path, packages)?;
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("cpk"))
        {
            packages.push(path);
        }
    }
    Ok(())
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
        let mut game = GameSession {
            root: dir.path().to_owned(),
            assets: Vec::new(),
            folders: BTreeMap::new(),
            warnings: Vec::new(),
        };
        game.index(&vfs)?;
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
        let games = vec![PathBuf::from("PAL4 安装")];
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
        save_games(&path, &[game.root])?;
        let (reopened, _) = GameSession::open(&load_games(&path)?[0])?;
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
    #[ignore = "requires a local PAL4 installation"]
    fn indexes_real_pal4_install() -> Result<()> {
        let path = std::env::var_os("YAOBOW_TEST_PAL4").context("set YAOBOW_TEST_PAL4")?;
        let (game, _) = GameSession::open(Path::new(&path))?;
        let archived = game
            .assets
            .iter()
            .find(|asset| {
                let relative = &asset.path[1..];
                relative.starts_with("gamedata/") && !game.root.join(relative).exists()
            })
            .context("expected entries from a CPK rather than just loose files")?;
        let settings_dir = tempfile::tempdir()?;
        let settings = settings_dir.path().join("games.json");
        save_games(&settings, std::slice::from_ref(&game.root))?;
        let (reopened, _) = GameSession::open(&load_games(&settings)?[0])?;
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
}
