#![cfg_attr(target_os = "vita", feature(stdarch_arm_neon_intrinsics))]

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
pub mod plain_fs;
#[cfg(feature = "sfb")]
pub mod sfb;
pub mod streaming_file;
pub mod ypk;
#[cfg(feature = "zpk")]
pub mod zpk;
#[cfg(feature = "zpkg")]
pub mod zpkg;

use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
};

use common::SeekRead;
use mini_fs::{LocalFs, MiniFs, ZipFs};

pub use catalog::{AssetCatalog, MountedPackage, PackageType};

#[cfg(target_os = "ps2")]
thread_local! {
    static PS2_CPK_DECODE_RESERVE: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

#[cfg(target_os = "ps2")]
pub fn reserve_ps2_cpk_decode_heap() {
    PS2_CPK_DECODE_RESERVE.with(|reserve| {
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(6 * 1024 * 1024).is_ok() {
            bytes.resize(6 * 1024 * 1024, 0);
            reserve.replace(Some(bytes));
        }
    });
}

#[cfg(not(target_os = "ps2"))]
pub fn reserve_ps2_cpk_decode_heap() {}

#[cfg(target_os = "ps2")]
pub(crate) fn release_ps2_cpk_decode_heap() {
    PS2_CPK_DECODE_RESERVE.with(|reserve| {
        reserve.replace(None);
    });
}

#[cfg(not(target_os = "ps2"))]
pub(crate) fn release_ps2_cpk_decode_heap() {}

#[cfg(feature = "cpk")]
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

pub fn init_virtual_fs<P: AsRef<Path>>(local_asset_path: P, pkg_key: Option<&str>) -> MiniFs {
    init_virtual_fs_with_catalog(local_asset_path, pkg_key).0
}

/// Same as [`init_virtual_fs`], but additionally returns an
/// [`AssetCatalog`] recording the physical relative path, VFS mount
/// point, and format of every package that got mounted. Useful for a
/// patcher that needs to map a VFS path back to the on-disk package
/// (and internal path within it) that should be rebuilt — see
/// [`AssetCatalog::resolve`] and [`cpk::CpkRebuilder`].
pub fn init_virtual_fs_with_catalog<P: AsRef<Path>>(
    local_asset_path: P,
    pkg_key: Option<&str>,
) -> (MiniFs, AssetCatalog) {
    log::debug!(
        "Initializing virtual file system with {:?}",
        local_asset_path.as_ref()
    );
    let local = LocalFs::new(local_asset_path.as_ref());
    let vfs = MiniFs::new(false).mount("/", local);
    let mut catalog = AssetCatalog::new(local_asset_path.as_ref());
    let vfs = mount_packages_recursive(
        vfs,
        local_asset_path.as_ref(),
        &PathBuf::from("./"),
        pkg_key,
        &mut catalog,
    );

    (vfs, catalog)
}

fn mount_packages_recursive(
    mut vfs: MiniFs,
    local_path: &Path,
    relative_path: &Path,
    pkg_key: Option<&str>,
    catalog: &mut AssetCatalog,
) -> MiniFs {
    let path = local_path.join(relative_path);
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name().eq_ignore_ascii_case("PALSound") {
                continue;
            }

            let new_path = relative_path.join(entry.file_name());
            vfs = mount_packages_recursive(vfs, local_path, &new_path, pkg_key.clone(), catalog);
        }
    } else {
        let vfs_path = PathBuf::from("/").join(relative_path.with_extension(""));
        // Physical path recorded in the catalog, relative to
        // `local_path`, without the `mount_packages_recursive` internal
        // `./` recursion prefix.
        let physical_relative_path = relative_path
            .strip_prefix("./")
            .unwrap_or(relative_path)
            .to_path_buf();

        match path.extension().and_then(|ext| ext.to_str()) {
            #[cfg(feature = "cpk")]
            Some("cpk") => {
                log::debug!("Mounting {:?} <- {:?}", &vfs_path, &path);
                match CpkFs::new(&path) {
                    Ok(cpk) => {
                        vfs = vfs.mount(vfs_path.clone(), cpk);
                        catalog.record(physical_relative_path, vfs_path, PackageType::Cpk);
                    }
                    Err(error) => {
                        log::error!("Skipping unreadable CPK package {:?}: {error:#}", &path);
                    }
                }
            }
            #[cfg(feature = "fmb")]
            Some("fmb") => {
                let vfs_path = vfs_path.parent().unwrap().join("Model");
                log::debug!("Mounting {:?} <- {:?}", &vfs_path, &path);
                vfs = vfs.mount(vfs_path.clone(), FmbFs::create(path).unwrap());
                catalog.record(physical_relative_path, vfs_path, PackageType::Fmb);
            }
            #[cfg(feature = "imd")]
            Some("imd") => {
                let vfs_path = vfs_path.parent().unwrap().join("Texture");
                log::debug!("Mounting {:?} <- {:?}", &vfs_path, &path);
                vfs = vfs.mount(vfs_path.clone(), ImdFs::create(path).unwrap());
                catalog.record(physical_relative_path, vfs_path, PackageType::Imd);
            }
            #[cfg(feature = "sfb")]
            Some("sfb") => {
                log::debug!("Mounting {:?} <- {:?}", &vfs_path, &path);
                vfs = vfs.mount(vfs_path.clone(), SfbFs::create(path).unwrap());
                catalog.record(physical_relative_path, vfs_path, PackageType::Sfb);
            }
            #[cfg(feature = "pkg")]
            Some("pkg") => match pkg_key {
                None => log::debug!("Didn't mount {:?} as pkg key is not provided", &path),
                Some(key) => {
                    log::debug!("Mounting {:?} <- {:?}", &vfs_path, &path);
                    vfs = vfs.mount(vfs_path.clone(), PkgFs::new(path, key).unwrap());
                    catalog.record(physical_relative_path, vfs_path, PackageType::Pkg);
                }
            },
            #[cfg(feature = "zpk")]
            Some("zpk") => {
                log::debug!("Mounting {:?} <- {:?}", &vfs_path, &path);
                vfs = vfs.mount(vfs_path.clone(), ZpkFs::create(path).unwrap());
                catalog.record(physical_relative_path, vfs_path, PackageType::Zpk);
            }
            #[cfg(feature = "zpkg")]
            Some("zpkg") => {
                log::debug!("Mounting {:?} <- {:?}", &vfs_path, &path);
                vfs = vfs.mount(vfs_path.clone(), ZpkgFs::create(path).unwrap());
                catalog.record(physical_relative_path, vfs_path, PackageType::Zpkg);
            }
            Some("zip") => {
                log::debug!("Mounting {:?} <- {:?}", &vfs_path, &path);
                let z = ZipFs::open(path).unwrap();
                vfs = vfs.mount(vfs_path.clone(), z);
                catalog.record(physical_relative_path, vfs_path, PackageType::Zip);
            }
            Some("ypk") => {
                log::debug!("Mounting {:?} <- {:?}", &vfs_path, &path);
                vfs = vfs.mount(vfs_path.clone(), ypk::YpkFs::new(path).unwrap());
                catalog.record(physical_relative_path, vfs_path, PackageType::Ypk);
            }
            _ => {}
        }
    }

    vfs
}

#[cfg(any(vita, target_os = "ps2"))]
fn create_reader<P: AsRef<Path>>(path: P) -> anyhow::Result<Box<dyn SeekRead>> {
    let file = std::fs::File::open(path.as_ref())?;
    Ok(Box::new(file))
}

#[cfg(any(windows, linux, macos, android))]
fn create_reader<P: AsRef<Path>>(path: P) -> anyhow::Result<Box<dyn SeekRead>> {
    let file = std::fs::File::open(path.as_ref())?;
    let mem = unsafe { memmap::MmapOptions::new().map(&file)? };
    Ok(Box::new(std::io::Cursor::new(mem)))
}
