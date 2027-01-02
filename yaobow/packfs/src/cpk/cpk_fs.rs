use crate::{create_reader, memory_file::MemoryFile};

use super::{CpkArchive, CpkEntry};
use mini_fs::{Entries, Entry, EntryKind, Store};
use std::{cell::RefCell, ffi::OsString, path::Path, rc::Rc};

pub struct CpkFs {
    cpk_archive: RefCell<CpkArchive>,
    #[cfg(not(target_arch = "wasm32"))]
    entry: Option<CpkEntry>,
}

impl CpkFs {
    pub fn new<P: AsRef<Path>>(cpk_path: P) -> anyhow::Result<CpkFs> {
        let reader = create_reader(cpk_path.as_ref())?;
        let cpk_archive = RefCell::new(CpkArchive::load(reader)?);
        #[cfg(target_arch = "wasm32")]
        log::info!(
            "Web boot: indexed CPK {:?} ({} entries)",
            cpk_path.as_ref().file_name(),
            cpk_archive.borrow().entries.len()
        );

        #[cfg(any(windows, linux, macos))]
        let entry = Some(cpk_archive.borrow_mut().build_directory()?);

        #[cfg(any(ios, android, vita))]
        let entry = None;
        Ok(CpkFs {
            cpk_archive,
            #[cfg(not(target_arch = "wasm32"))]
            entry,
        })
    }
}

impl Store for CpkFs {
    type File = MemoryFile;

    fn open_path(&self, path: &Path) -> std::io::Result<Self::File> {
        // need ad-hoc conversion to windows path
        // since the crc hashed path was hard-coded with back-slash dir separator
        let path = path.to_string_lossy().replace("/", r"\");
        let path = Path::new(path.chars().as_str());
        let lower = path.to_str().unwrap().to_lowercase();
        let (encoded, _, _) = encoding_rs::GBK.encode(&lower);
        self.cpk_archive.borrow_mut().open(&encoded)
    }

    fn entries_path(&self, p: &Path) -> std::io::Result<Entries<'_>> {
        #[cfg(target_arch = "wasm32")]
        {
            // A browser listing needs only these direct children, not a
            // synchronous Blob read for every name in the whole archive.
            let path = p.to_string_lossy().replace("/", "\\");
            let entries = self.cpk_archive.borrow_mut().list_children(&path)?;
            return Ok(Entries::new(entries.into_iter().map(|(name, dir)| {
                Ok(Entry {
                    name: OsString::from(name),
                    kind: if dir { EntryKind::Dir } else { EntryKind::File },
                })
            })));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(entry) = self.entry.as_ref() {
            let entries = entry.ls(p)?;
            Ok(Entries::new(CpkEntryIter::new(Box::new(
                entries.into_iter(),
            ))))
        } else {
            Ok(Entries::new(vec![]))
        }
    }
}

pub struct CpkEntryIter<'a> {
    entries: Box<dyn Iterator<Item = Rc<RefCell<CpkEntry>>> + 'a>,
}

impl<'a> CpkEntryIter<'a> {
    pub fn new(entries: Box<dyn Iterator<Item = Rc<RefCell<CpkEntry>>> + 'a>) -> Self {
        Self { entries }
    }
}

impl<'a> Iterator for CpkEntryIter<'a> {
    type Item = std::io::Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        self.entries.next().and_then(|e| {
            Some(Ok(Entry {
                name: OsString::from(e.borrow().name()),
                kind: if e.borrow().is_dir() {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                },
            }))
        })
    }
}
