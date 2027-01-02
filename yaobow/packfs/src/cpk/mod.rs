pub use cpk_archive::{CpkArchive, CpkEntry};
#[cfg(any(not(all(target_arch = "wasm32", target_os = "unknown")), feature = "browser-runtime"))]
pub use cpk_fs::CpkFs;
#[cfg(not(target_arch = "wasm32"))]
pub use cpk_writer::{CpkEdit, CpkRebuildError, CpkRebuilder};
pub use crc::crc_checksum;

mod cpk_archive;
#[cfg(any(not(all(target_arch = "wasm32", target_os = "unknown")), feature = "browser-runtime"))]
mod cpk_fs;
#[cfg(not(target_arch = "wasm32"))]
mod cpk_writer;
mod crc;
