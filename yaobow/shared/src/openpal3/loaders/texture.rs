use mini_fs::{File, MiniFs, StoreExt};
use std::{
    cell::RefCell,
    io,
    path::{Path, PathBuf},
};

pub(in crate::openpal3) struct TextureProbe {
    path: PathBuf,
    opened: RefCell<Option<File>>,
}

impl TextureProbe {
    pub(in crate::openpal3) fn dds_first(vfs: &MiniFs, authored: PathBuf) -> Self {
        let dds = authored.with_extension("dds");
        Self::new(vfs, dds, authored)
    }

    pub(in crate::openpal3) fn relative_dds_first(
        vfs: &MiniFs,
        parent: &Path,
        authored: &Path,
    ) -> Self {
        Self::new(
            vfs,
            parent.join(authored.with_extension("dds")),
            parent.join(authored),
        )
    }

    fn new(vfs: &MiniFs, dds: PathBuf, authored: PathBuf) -> Self {
        let (path, opened) = match vfs.open(&dds) {
            Ok(file) => (dds, Some(file)),
            Err(_) => (authored, None),
        };
        Self {
            path,
            opened: RefCell::new(opened),
        }
    }

    pub(in crate::openpal3) fn path(&self) -> &Path {
        &self.path
    }

    pub(in crate::openpal3) fn open(&self, vfs: &MiniFs) -> io::Result<File> {
        self.opened.take().map_or_else(|| vfs.open(&self.path), Ok)
    }

    #[cfg(vulkan)]
    pub(super) fn is_dxt3(&self, vfs: &MiniFs) -> io::Result<bool> {
        use std::io::{Read, Seek};

        let mut file = self.open(vfs)?;
        let mut header = [0; 88];
        let is_dxt3 = file.read_exact(&mut header).is_ok()
            && &header[..4] == b"DDS "
            && &header[84..] == b"DXT3";
        if file.rewind().is_ok() {
            self.opened.replace(Some(file));
        }
        Ok(is_dxt3)
    }
}
