#![cfg_attr(target_os = "vita", feature(stdarch_arm_neon_intrinsics))]

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub mod catalog;
#[cfg(feature = "cpk")]
pub mod cpk;
#[cfg(feature = "fmb")]
pub mod fmb;
#[cfg(feature = "imd")]
pub mod imd;
pub mod memory_file;
#[cfg(feature = "pkg")]
pub mod pkg;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub mod plain_fs;
#[cfg(feature = "sfb")]
pub mod sfb;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub mod streaming_file;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub mod ypk;
#[cfg(feature = "zpk")]
pub mod zpk;
#[cfg(feature = "zpkg")]
pub mod zpkg;

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use std::{
    fs,
    path::{Path, PathBuf},
};

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use common::SeekRead;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use mini_fs::{LocalFs, MiniFs, ZipFs};

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub use catalog::{AssetCatalog, MountedPackage, PackageType};

#[cfg(feature = "cpk")]
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use crate::cpk::CpkFs;
#[cfg(feature = "fmb")]
use crate::fmb::fmb_fs::FmbFs;
#[cfg(feature = "imd")]
use crate::imd::imd_fs::ImdFs;
#[cfg(feature = "pkg")]
use crate::pkg::pkg_fs::PkgFs;
#[cfg(feature = "sfb")]
use crate::sfb::sfb_fs::SfbFs;
#[cfg(feature = "zpk")]
use crate::zpk::zpk_fs::ZpkFs;
#[cfg(feature = "zpkg")]
use crate::zpkg::zpkg_fs::ZpkgFs;

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub fn init_virtual_fs<P: AsRef<Path>>(local_asset_path: P, pkg_key: Option<&str>) -> MiniFs {
    init_virtual_fs_with_catalog(local_asset_path, pkg_key).0
}

/// Same as [`init_virtual_fs`], but additionally returns an
/// [`AssetCatalog`] recording the physical relative path, VFS mount
/// point, and format of every package that got mounted. Useful for a
/// patcher looking up candidate packages by mount prefix. The catalog
/// does not verify which package actually contains a member.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub fn init_virtual_fs_with_catalog<P: AsRef<Path>>(
    local_asset_path: P,
    pkg_key: Option<&str>,
) -> (MiniFs, AssetCatalog) {
    let MountedAssets {
        vfs,
        catalog,
        warnings,
    } = mount_assets(
        local_asset_path.as_ref(),
        pkg_key,
        MountProfile::Stock,
        true,
    )
    .expect("initialize asset file system");
    for warning in warnings {
        log::error!("{warning}");
    }
    (vfs, catalog)
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
#[derive(Clone, Copy)]
pub enum MountProfile<'a> {
    /// Keep stock discovery order, extension matching and PALSound exclusion.
    Stock,
    /// Scan only these extensions, case-insensitively and in sorted path order.
    Scoped {
        extensions: &'a [&'a str],
        /// Paths relative to the installation root; empty means the entire root.
        directories: &'a [PathBuf],
    },
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub struct MountedAssets {
    pub vfs: MiniFs,
    pub catalog: AssetCatalog,
    pub warnings: Vec<String>,
}

/// Mount an installation, reporting unreadable archives without discarding
/// the working mounts. Directory discovery errors are fatal.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub fn try_mount_assets(
    root: &Path,
    pkg_key: Option<&str>,
    profile: MountProfile<'_>,
) -> anyhow::Result<MountedAssets> {
    mount_assets(root, pkg_key, profile, false)
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn mount_assets(
    root: &Path,
    #[cfg_attr(not(feature = "pkg"), allow(unused_variables))] pkg_key: Option<&str>,
    profile: MountProfile<'_>,
    stock_errors: bool,
) -> anyhow::Result<MountedAssets> {
    log::debug!("Initializing virtual file system with {:?}", root);
    if !stock_errors {
        anyhow::ensure!(
            root.is_dir(),
            "Not an installation directory: {}",
            root.display()
        );
    }
    let mut packages = Vec::new();
    match profile {
        MountProfile::Scoped { directories, .. } if !directories.is_empty() => {
            for dir in directories {
                anyhow::ensure!(
                    dir.components()
                        .all(|part| matches!(part, std::path::Component::Normal(_))),
                    "Package scan path must be relative to the installation: {}",
                    dir.display()
                );
                collect_packages(root, dir, None, profile, &mut packages)?;
            }
        }
        _ => collect_packages(root, Path::new(""), None, profile, &mut packages)?,
    }
    if matches!(profile, MountProfile::Scoped { .. }) {
        packages.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    }

    let mut vfs = MiniFs::new(false).mount("/", LocalFs::new(root));
    let mut catalog = AssetCatalog::new(root);
    let mut warnings = Vec::new();
    for (relative, kind) in packages {
        let path = root.join(&relative);
        let target = Path::new("/").join(relative.with_extension(""));
        macro_rules! mount {
            ($target:expr, $store:expr) => {{
                let target = $target;
                log::debug!("Mounting {:?} <- {:?}", &target, &path);
                match $store {
                    Ok(store) => {
                        vfs = vfs.mount(target.clone(), store);
                        catalog.record(relative, target, kind);
                    }
                    Err(error) => {
                        let error = anyhow::Error::from(error)
                            .context(format!("Skipping unreadable package {}", path.display()));
                        if stock_errors && kind != PackageType::Cpk {
                            return Err(error);
                        }
                        warnings.push(format!("{error:#}"));
                    }
                }
            }};
        }
        match kind {
            #[cfg(feature = "cpk")]
            PackageType::Cpk => mount!(target, CpkFs::new(&path)),
            #[cfg(feature = "fmb")]
            PackageType::Fmb => {
                mount!(target.parent().unwrap().join("Model"), FmbFs::create(&path))
            }
            #[cfg(feature = "imd")]
            PackageType::Imd => mount!(
                target.parent().unwrap().join("Texture"),
                ImdFs::create(&path)
            ),
            #[cfg(feature = "sfb")]
            PackageType::Sfb => mount!(target, SfbFs::create(&path)),
            #[cfg(feature = "pkg")]
            PackageType::Pkg => match pkg_key {
                Some(key) => mount!(target, PkgFs::new(&path, key)),
                None if matches!(profile, MountProfile::Scoped { .. }) => {
                    warnings.push(format!(
                        "No package reader configured for {}",
                        path.display()
                    ));
                }
                None => log::debug!("Didn't mount {:?} as pkg key is not provided", &path),
            },
            #[cfg(feature = "zpk")]
            PackageType::Zpk => mount!(target, ZpkFs::create(&path)),
            #[cfg(feature = "zpkg")]
            PackageType::Zpkg => mount!(target, ZpkgFs::create(&path)),
            PackageType::Zip => mount!(target, ZipFs::open(&path)),
            PackageType::Ypk => mount!(target, ypk::YpkFs::new(&path)),
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }
    Ok(MountedAssets {
        vfs,
        catalog,
        warnings,
    })
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn collect_packages(
    root: &Path,
    relative_path: &Path,
    file_type: Option<fs::FileType>,
    profile: MountProfile<'_>,
    packages: &mut Vec<(PathBuf, PackageType)>,
) -> anyhow::Result<()> {
    use anyhow::Context as _;

    let path = root.join(relative_path);
    let stock = matches!(profile, MountProfile::Stock);
    if !stock && file_type.is_some_and(|kind| !kind.is_dir() && !kind.is_file()) {
        return Ok(());
    }
    let is_dir = file_type
        .filter(|kind| !kind.is_symlink())
        .map_or_else(|| path.is_dir(), |kind| kind.is_dir());
    if is_dir {
        for entry in fs::read_dir(&path).with_context(|| format!("list {}", path.display()))? {
            let entry = entry.with_context(|| format!("list {}", path.display()))?;
            let name = entry.file_name();
            if stock && name.eq_ignore_ascii_case("PALSound") {
                continue;
            }
            let kind = entry.file_type();
            collect_packages(
                root,
                &relative_path.join(name),
                if stock { kind.ok() } else { Some(kind?) },
                profile,
                packages,
            )?;
        }
    } else if let Some(ext) = relative_path.extension().and_then(|ext| ext.to_str()) {
        let included = match profile {
            MountProfile::Stock => !ext.bytes().any(|byte| byte.is_ascii_uppercase()),
            MountProfile::Scoped { extensions, .. } => extensions
                .iter()
                .any(|candidate| ext.eq_ignore_ascii_case(candidate)),
        };
        if included && let Some(kind) = PackageType::from_extension(ext) {
            packages.push((relative_path.to_owned(), kind));
        }
    }
    Ok(())
}

#[cfg(vita)]
fn create_reader<P: AsRef<Path>>(path: P) -> anyhow::Result<Box<dyn SeekRead>> {
    let file = std::fs::File::open(path.as_ref())?;
    Ok(Box::new(file))
}

#[cfg(any(windows, linux, macos, ios, android))]
fn create_reader<P: AsRef<Path>>(path: P) -> anyhow::Result<Box<dyn SeekRead>> {
    let file = std::fs::File::open(path.as_ref())?;
    let mem = unsafe { memmap::MmapOptions::new().map(&file)? };
    Ok(Box::new(std::io::Cursor::new(mem)))
}

#[cfg(all(
    target_arch = "wasm32",
    target_os = "unknown",
    feature = "browser-runtime"
))]
pub mod browser;

#[cfg(all(
    target_arch = "wasm32",
    target_os = "unknown",
    feature = "browser-runtime"
))]
pub use browser::init_virtual_fs;

#[cfg(all(
    target_arch = "wasm32",
    target_os = "unknown",
    feature = "browser-runtime"
))]
fn create_reader<P: AsRef<std::path::Path>>(path: P) -> anyhow::Result<Box<dyn common::SeekRead>> {
    Ok(Box::new(std::io::BufReader::with_capacity(
        64 * 1024,
        browser::open(path.as_ref())?,
    )))
}
