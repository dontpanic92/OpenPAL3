use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use packfs::{MountProfile, MountedAssets, try_mount_assets};
use shared::GameType;

use crate::assets::{AssetIndex, BrowseProfile};

pub const SELECTABLE_TITLES: [GameType; 5] = [
    GameType::PAL5,
    GameType::PAL5Q,
    GameType::SWD5,
    GameType::SWDHC,
    GameType::SWDCF,
];

pub fn mount_configured(root: &Path, title: GameType) -> Result<MountedAssets> {
    try_mount_assets(root, title.pkg_key(), MountProfile::Stock)
}

pub struct LibraryInstallation {
    pub root: PathBuf,
    pub title: GameType,
    pub mounts: MountedAssets,
    pub index: AssetIndex,
}

pub fn open_library(root: &Path, title: Option<GameType>) -> Result<LibraryInstallation> {
    let root = root
        .canonicalize()
        .with_context(|| format!("open installation {}", root.display()))?;
    let mut mounts = mount_library_assets(&root, title)?;
    let index = AssetIndex::read(&mounts.vfs, BrowseProfile::Library, &mut mounts.warnings)?;
    let title = check_layout(&index, title).with_context(|| match mounts.warnings.first() {
        Some(warning) => format!(
            "Could not recognize {}. Archive warning: {warning}",
            root.display()
        ),
        None => format!("Could not recognize {}", root.display()),
    })?;
    Ok(LibraryInstallation {
        root,
        title,
        mounts,
        index,
    })
}

pub fn mount_library_assets(root: &Path, title: Option<GameType>) -> Result<MountedAssets> {
    let mut directories = Vec::new();
    let extensions: &[_] = match title {
        Some(GameType::PAL5 | GameType::PAL5Q) => &["pkg"],
        Some(GameType::SWD5 | GameType::SWDHC | GameType::SWDCF) => &["sfb", "fmb", "imd"],
        None | Some(GameType::PAL3 | GameType::PAL3A | GameType::PAL4) => {
            directories = cpk_directories(root)?;
            &["cpk"]
        }
        Some(title) => anyhow::bail!("The game library does not support {}", title.config_key()),
    };
    try_mount_assets(
        root,
        title.and_then(|title| title.pkg_key()),
        MountProfile::Scoped {
            extensions,
            directories: &directories,
        },
    )
}

fn cpk_directories(root: &Path) -> Result<Vec<PathBuf>> {
    let mut directories = Vec::new();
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
            directories.push(PathBuf::from(name));
        }
    }
    ensure!(
        has_game_data,
        "Choose a PAL3, PAL3A, or PAL4 installation folder containing basedata or gamedata."
    );
    Ok(directories)
}

fn check_layout(index: &AssetIndex, title: Option<GameType>) -> Result<GameType> {
    let paths = || index.assets.iter().map(|asset| asset.search_key());
    if let Some(title) = title.filter(|title| SELECTABLE_TITLES.contains(title)) {
        let recognized = match title {
            GameType::PAL5 | GameType::PAL5Q => {
                paths().any(|path| path == "/config/data/mapinfo.ini")
            }
            _ => paths().any(|path| {
                path.strip_prefix("/act/")
                    .and_then(|name| name.strip_suffix(".atp"))
                    .is_some_and(|stem| {
                        stem.len() == 8 && stem.bytes().all(|byte| byte.is_ascii_digit())
                    })
            }),
        };
        ensure!(
            recognized,
            "No recognizable {} data. Choose the game folder, not a subfolder.",
            title.config_key()
        );
        return Ok(title);
    }

    let mut pal3 = false;
    let mut pal3a = false;
    let mut pal4 = false;
    for path in paths() {
        pal3 |= path == "/basedata/basedata/ui/uilib/ui_opt.tli";
        pal3a |= path == "/basedata/basedata/ui/uiartist.plug";
        pal4 |= path.starts_with("/gamedata/script/") && path.ends_with(".csb");
    }
    match (pal3, pal3a, pal4) {
        (true, false, false) => Ok(GameType::PAL3),
        (false, true, false) => Ok(GameType::PAL3A),
        (false, false, true) => Ok(GameType::PAL4),
        (false, false, false) => anyhow::bail!("No PAL3, PAL3A, or PAL4 assets were found."),
        _ => anyhow::bail!(
            "Assets from more than one game were found. Choose a single installation."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mini_fs::StoreExt;
    use std::io::Read;

    #[test]
    fn browse_mounts_keep_order_and_fall_through_to_loose_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(root.join("ACT/Model"))?;
        fs::write(root.join("ACT/00000001.atp"), b"")?;
        fs::write(root.join("ACT/Model/same.dff"), b"loose")?;
        fs::write(root.join("ACT/Model/loose.dff"), b"loose")?;
        fs::write(root.join("ACT/broken.fmb"), b"bad")?;

        fn write_fmb(path: &Path, name: &str, data: u8) -> Result<()> {
            let mut bytes = b"FMB ".to_vec();
            for field in [28 + name.len() as u32 + 1, 0, 1, 1, 0, 0, name.len() as u32] {
                bytes.extend(field.to_le_bytes());
            }
            bytes.extend(name.as_bytes());
            bytes.push(data);
            bytes.extend(1u32.to_le_bytes());
            Ok(fs::write(path, bytes)?)
        }
        write_fmb(&root.join("ACT/a.fmb"), "same.dff", b'a')?;
        write_fmb(&root.join("ACT/aa.fmb"), "lower.dff", b'l')?;
        write_fmb(&root.join("ACT/b.FMB"), "same.dff", b'b')?;
        let library = open_library(root, Some(GameType::SWD5))?;
        let configured = mount_configured(root, GameType::SWD5)?;
        let mounts = library.mounts.catalog.mounts();
        assert_eq!(mounts.len(), 3);
        assert_eq!(mounts[0].physical_relative_path, Path::new("ACT/a.fmb"));
        assert_eq!(mounts[2].physical_relative_path, Path::new("ACT/b.FMB"));
        assert!(
            mounts
                .iter()
                .all(|mount| mount.vfs_mount_point == Path::new("/ACT/Model"))
        );
        assert_eq!(configured.catalog.mounts().len(), 2); // Stock does not mount uppercase extensions.
        for (mounts, expected) in [(library.mounts, b'b'), (configured, b'a')] {
            assert_eq!(mounts.warnings.len(), 1);
            assert!(mounts.warnings[0].contains("broken.fmb"));
            let mut data = Vec::new();
            mounts
                .vfs
                .open("/ACT/Model/same.dff")?
                .read_to_end(&mut data)?;
            assert_eq!(data, [expected]);
            for (path, expected) in [
                ("/ACT/Model/lower.dff", b"l".as_slice()),
                ("/ACT/Model/loose.dff", b"loose".as_slice()),
            ] {
                data.clear();
                mounts.vfs.open(path)?.read_to_end(&mut data)?;
                assert_eq!(data, expected);
            }
        }
        Ok(())
    }

    #[test]
    fn automatic_detection_scopes_archive_scan_and_reports_ambiguity() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(root.join("gamedata/script"))?;
        fs::create_dir_all(root.join("unrelated"))?;
        fs::write(root.join("gamedata/script/sample.csb"), b"")?;
        fs::write(root.join("gamedata/broken.CPK"), b"bad")?;
        fs::write(root.join("unrelated/ignored.cpk"), b"bad")?;
        let library = open_library(root, None)?;
        assert_eq!(library.title, GameType::PAL4);
        assert_eq!(library.mounts.warnings.len(), 1);
        assert!(library.mounts.warnings[0].contains("broken.CPK"));

        fs::create_dir_all(root.join("basedata/basedata/ui/uilib"))?;
        fs::write(root.join("basedata/basedata/ui/uilib/ui_opt.tli"), b"")?;
        let error = open_library(root, None)
            .err()
            .context("expected ambiguous layout")?;
        assert!(format!("{error:#}").contains("more than one game"));
        Ok(())
    }
}
