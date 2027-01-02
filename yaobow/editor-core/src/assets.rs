use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result};
use mini_fs::{EntryKind, MiniFs, StoreExt};

pub const ROOT: &str = "/";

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

    fn classify(name: &str, profile: BrowseProfile) -> Self {
        let ext = match profile {
            BrowseProfile::Categories => Path::new(name).extension().and_then(|ext| ext.to_str()),
            BrowseProfile::Library => name.rsplit_once('.').map(|(_, ext)| ext),
        };
        match ext.unwrap_or_default().to_ascii_lowercase().as_str() {
            "scn" | "nav" | "bsp" | "gob" => Self::Scene,
            "mv3" | "cvd" | "dff" | "anm" | "pol" => Self::Model,
            "tga" | "png" | "dds" | "bmp" | "jpg" | "jpeg" => Self::Texture,
            "mp3" | "smp" | "wav" | "ogg" => Self::Audio,
            "bik" => Self::Video,
            "sce" | "nod" | "asm" => Self::Script,
            "ini" | "txt" | "cfg" | "csv" | "xml" | "json" => Self::Data,
            "h" if profile == BrowseProfile::Categories => Self::Script,
            "log" | "conf" if profile == BrowseProfile::Categories => Self::Data,
            "ifp" if profile == BrowseProfile::Library => Self::Model,
            "scs" | "csb" if profile == BrowseProfile::Library => Self::Script,
            "amf" | "gdb" if profile == BrowseProfile::Library => Self::Data,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BrowseProfile {
    /// Strict inventory for the file tree and search.
    Library,
    /// Original resource categories; retain partial results on listing errors.
    Categories,
}

#[derive(Debug)]
pub struct Asset {
    pub path: String,
    pub name: String,
    pub kind: AssetKind,
    search_key: String,
}

impl Asset {
    pub fn search_key(&self) -> &str {
        &self.search_key
    }
}

#[derive(Debug)]
pub enum Entry {
    Folder { path: String, name: String },
    File(usize),
}

#[derive(Default)]
pub struct AssetIndex {
    pub assets: Vec<Asset>,
    pub folders: BTreeMap<String, Vec<Entry>>,
}

impl AssetIndex {
    pub fn read(vfs: &MiniFs, profile: BrowseProfile, warnings: &mut Vec<String>) -> Result<Self> {
        fn listed<T>(
            result: std::io::Result<T>,
            dir: &str,
            profile: BrowseProfile,
            warnings: &mut Vec<String>,
        ) -> Result<Option<T>> {
            match result.with_context(|| format!("list VFS directory {dir}")) {
                Ok(value) => Ok(Some(value)),
                Err(error) if profile == BrowseProfile::Categories => {
                    warnings.push(format!("{error:#}"));
                    Ok(None)
                }

                Err(error) => Err(error),
            }
        }

        let mut index = Self::default();
        let mut pending = vec![ROOT.to_owned()];
        while let Some(dir) = pending.pop() {
            let Some(children) = listed(vfs.entries(&dir), &dir, profile, warnings)? else {
                continue;
            };
            let mut children = children
                .filter_map(|entry| listed(entry, &dir, profile, warnings).transpose())
                .collect::<Result<Vec<_>>>()?;
            if profile == BrowseProfile::Library {
                children.sort_by_cached_key(|entry| {
                    (
                        entry.kind != EntryKind::Dir,
                        entry.name.to_string_lossy().to_lowercase(),
                        entry.name.clone(),
                    )
                });
            }
            let mut entries = Vec::new();
            for entry in children {
                // LocalFs names are store-relative; archive names are basenames.
                let Some(name) = Path::new(&entry.name)
                    .file_name()
                    .and_then(|name| name.to_str())
                else {
                    warnings.push(format!(
                        "Skipped a non-Unicode or unnamed entry under {dir}"
                    ));
                    continue;
                };
                let path = format!("{}/{name}", dir.trim_end_matches('/'));
                if entry.kind == EntryKind::Dir {
                    if profile == BrowseProfile::Library {
                        entries.push(Entry::Folder {
                            path: path.clone(),
                            name: name.to_owned(),
                        });
                    }
                    pending.push(path);
                } else {
                    if profile == BrowseProfile::Library {
                        entries.push(Entry::File(index.assets.len()));
                    }
                    index.assets.push(Asset {
                        search_key: path.to_lowercase(),
                        path,
                        name: name.to_owned(),
                        kind: AssetKind::classify(name, profile),
                    });
                }
            }
            if profile == BrowseProfile::Library {
                index.folders.insert(dir, entries);
            }
        }
        Ok(index)
    }

    pub fn search(&self, query: &str, kind: Option<AssetKind>) -> Vec<usize> {
        let query = query.to_lowercase();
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

#[cfg(test)]
mod tests {
    use super::*;
    use mini_fs::LocalFs;
    use std::fs;

    #[test]
    fn shared_inventory_keeps_tree_ids_and_category_policies() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("role"))?;
        for name in ["云天河.DDS", "cutscene.CSB", "role.h", "clip.ifp"] {
            fs::write(dir.path().join("role").join(name), b"")?;
        }
        let vfs = MiniFs::new(false).mount(ROOT, LocalFs::new(dir.path()));
        let mut warnings = Vec::new();
        let library = AssetIndex::read(&vfs, BrowseProfile::Library, &mut warnings)?;
        let categories = AssetIndex::read(&vfs, BrowseProfile::Categories, &mut warnings)?;
        let hits = library.search("role 云天河 DDS", Some(AssetKind::Texture));
        assert_eq!(hits.len(), 1);
        assert!(
            library.folders["/role"]
                .iter()
                .any(|entry| matches!(entry, Entry::File(id) if *id == hits[0]))
        );
        assert!(library.search("DDS", Some(AssetKind::Model)).is_empty());
        for (name, library_kind, category_kind) in [
            ("云天河.DDS", AssetKind::Texture, AssetKind::Texture),
            ("cutscene.CSB", AssetKind::Script, AssetKind::Other),
            ("role.h", AssetKind::Other, AssetKind::Script),
            ("clip.ifp", AssetKind::Model, AssetKind::Other),
        ] {
            let path = format!("/role/{name}");
            for (index, kind) in [(&library, library_kind), (&categories, category_kind)] {
                assert!(
                    index
                        .assets
                        .iter()
                        .any(|asset| asset.path == path && asset.kind == kind)
                );
            }
        }
        assert!(warnings.is_empty());
        Ok(())
    }
}
