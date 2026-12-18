use mini_fs::{File, MiniFs, StoreExt};
use radiance::rendering::{ResolvedTexture, TextureDef, TextureStore};
use std::{
    cell::{OnceCell, RefCell},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone, Copy)]
pub(in crate::openpal3) struct TextureSource<'a> {
    pub vfs: &'a MiniFs,
    scope: Option<u64>,
}

impl<'a> TextureSource<'a> {
    pub fn new(vfs: &'a MiniFs, scope: Option<u64>) -> Self {
        Self { vfs, scope }
    }

    pub fn new_scope() -> u64 {
        static NEXT_SCOPE: AtomicU64 = AtomicU64::new(1);
        NEXT_SCOPE.fetch_add(1, Ordering::Relaxed)
    }
}

#[derive(Clone, Copy)]
pub(in crate::openpal3) enum TextureKind {
    Geom,
    Prop,
    Menu,
    #[cfg(vulkan)]
    Baked,
    Lightmap,
}

pub(in crate::openpal3) struct TextureRequest {
    dds: PathBuf,
    authored: PathBuf,
    resolved: OnceCell<TextureProbe>,
}

struct TextureProbe {
    path: PathBuf,
    opened: RefCell<Option<File>>,
    cacheable: bool,
}

impl TextureRequest {
    pub fn dds_first(authored: PathBuf) -> Self {
        let dds = authored.with_extension("dds");
        Self {
            dds,
            authored,
            resolved: OnceCell::new(),
        }
    }

    pub fn relative_dds_first(parent: &Path, authored: &Path) -> Self {
        Self {
            dds: parent.join(authored.with_extension("dds")),
            authored: parent.join(authored),
            resolved: OnceCell::new(),
        }
    }

    fn resolve(&self, vfs: &MiniFs) -> &TextureProbe {
        self.resolved.get_or_init(|| {
            let (path, opened, cacheable) = match vfs.open(&self.dds) {
                Ok(file) => (self.dds.clone(), Some(file), true),
                Err(error) => (
                    self.authored.clone(),
                    None,
                    error.kind() == io::ErrorKind::NotFound,
                ),
            };
            TextureProbe {
                path,
                opened: RefCell::new(opened),
                cacheable,
            }
        })
    }

    pub fn load(
        &self,
        source: TextureSource<'_>,
        kind: TextureKind,
        required: bool,
    ) -> io::Result<Arc<TextureDef>> {
        let straight = match kind {
            TextureKind::Prop => true,
            TextureKind::Geom => cfg!(vulkan),
            #[cfg(vulkan)]
            TextureKind::Baked => true,
            TextureKind::Menu | TextureKind::Lightmap => false,
        };
        let auto_only = matches!(kind, TextureKind::Lightmap);
        let white_if_missing = match kind {
            #[cfg(vulkan)]
            TextureKind::Baked => true,
            TextureKind::Lightmap => true,
            _ => false,
        };
        let decode = |mut file: File| {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            Ok(image::load_from_memory(&bytes)
                .or_else(|error| {
                    if auto_only {
                        log::error!("Cannot load texture: {error}");
                        Err(error)
                    } else {
                        image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
                    }
                })
                .ok()
                .map(|img| img.to_rgba8()))
        };
        let read = |file: io::Result<File>| match file {
            Ok(file) => decode(file).map(|image| (image, true)),
            Err(error) if required => Err(error),
            Err(_) => Ok((
                white_if_missing
                    .then(|| image::RgbaImage::from_pixel(16, 16, image::Rgba([255; 4]))),
                false,
            )),
        };
        let open = |probe: &TextureProbe| {
            if auto_only && probe.path.file_stem().is_none() {
                Err(io::ErrorKind::NotFound.into())
            } else {
                probe.open(source.vfs)
            }
        };
        if let Some(scope) = source.scope {
            let key = format!("{scope}:{auto_only}:{:?}:{:?}", self.dds, self.authored);
            return TextureStore::get_or_try_resolve(&key, straight, || {
                let probe = self.resolve(source.vfs);
                let (image, loaded) = read(open(probe))?;
                let name = probe.path.to_str().unwrap().to_owned();
                Ok(match image {
                    Some(image) if loaded => ResolvedTexture::Asset {
                        name,
                        image,
                        cacheable: probe.cacheable,
                    },
                    image => ResolvedTexture::Substitute { name, image },
                })
            });
        }

        let probe = self.resolve(source.vfs);
        let name = probe.path.to_str().unwrap();
        let mut file = if required { Some(open(probe)?) } else { None };
        let mut error = None;
        let update = || match read(file.take().map_or_else(|| open(probe), Ok)) {
            Ok((image, _)) => image,
            Err(err) => {
                error = Some(err);
                None
            }
        };
        let texture = if straight {
            TextureStore::get_or_update_straight(name, update)
        } else {
            TextureStore::get_or_update(name, update)
        };
        error.map_or(Ok(texture), Err)
    }

    #[cfg(vulkan)]
    pub(super) fn authored(&self) -> &Path {
        &self.authored
    }

    #[cfg(vulkan)]
    pub(super) fn is_dxt3(&self, vfs: &MiniFs) -> io::Result<bool> {
        self.resolve(vfs).is_dxt3(vfs)
    }
}

impl TextureProbe {
    fn open(&self, vfs: &MiniFs) -> io::Result<File> {
        self.opened.take().map_or_else(|| vfs.open(&self.path), Ok)
    }

    #[cfg(vulkan)]
    fn is_dxt3(&self, vfs: &MiniFs) -> io::Result<bool> {
        use std::io::Seek;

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

#[cfg(test)]
mod tests {
    use super::*;
    use mini_fs::{RamFile, RamFs, Store};
    use std::{cell::Cell, rc::Rc};

    struct TestStore {
        files: RefCell<RamFs>,
        opens: Cell<usize>,
        fail_dds: Cell<bool>,
    }

    struct CountingStore(Rc<TestStore>);

    impl Store for CountingStore {
        type File = RamFile;

        fn open_path(&self, path: &Path) -> io::Result<Self::File> {
            self.0.opens.set(self.0.opens.get() + 1);
            if self.0.fail_dds.get() && path.extension().is_some_and(|ext| ext == "dds") {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.0.files.borrow().open_path(path)
        }
    }

    #[test]
    fn pal3_logical_texture_key_caches_fallback_and_isolates_sources_and_alpha() {
        let store = Rc::new(TestStore {
            files: RefCell::new(RamFs::new()),
            opens: Cell::new(0),
            fail_dds: Cell::new(false),
        });
        let vfs = MiniFs::new(false).mount("/", CountingStore(store.clone()));
        let source = TextureSource::new(&vfs, Some(TextureSource::new_scope()));
        let load = |source, kind, extension: &str| {
            TextureRequest::dds_first(Path::new("/test/logical/wall").with_extension(extension))
                .load(source, kind, false)
                .unwrap()
        };
        let missing = load(source, TextureKind::Prop, "tga");
        assert!(!missing.is_loaded());
        assert_eq!(store.opens.replace(0), 2);
        #[cfg(vulkan)]
        {
            let white = load(source, TextureKind::Baked, "tga");
            assert_ne!(white.cache_key(), missing.cache_key());
            white.with_image(|image| assert_eq!(image.unwrap().dimensions(), (16, 16)));
            assert_eq!(store.opens.replace(0), 2);
        }
        let tga = &[
            0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 32, 8, 0, 0, 255, 128,
        ][..];
        store.files.borrow_mut().touch("test/logical/wall.tga", tga);
        let fallback = load(source, TextureKind::Prop, "tga");
        assert!(fallback.is_loaded());
        assert_eq!(fallback.name(), "/test/logical/wall.tga");
        assert_eq!(store.opens.replace(0), 2);
        assert!(Arc::ptr_eq(
            &fallback,
            &load(source, TextureKind::Prop, "tga")
        ));
        assert_eq!(store.opens.get(), 0);

        let premultiplied = load(source, TextureKind::Menu, "tga");
        assert_ne!(fallback.cache_key(), premultiplied.cache_key());
        assert_eq!(
            premultiplied.with_image(|image| image.unwrap().get_pixel(0, 0).0),
            [128, 0, 0, 128]
        );
        assert!(!load(source, TextureKind::Prop, "bmp").is_loaded());

        store.files.borrow_mut().touch("test/logical/wall.dds", tga);
        let new_source = TextureSource::new(&vfs, Some(TextureSource::new_scope()));
        store.fail_dds.set(true);
        let temporary_fallback = load(new_source, TextureKind::Prop, "tga");
        assert_eq!(temporary_fallback.name(), "/test/logical/wall.tga");
        store.fail_dds.set(false);
        store.opens.set(0);
        let preferred = load(new_source, TextureKind::Prop, "tga");
        assert_eq!(preferred.name(), "/test/logical/wall.dds");
        assert_ne!(preferred.cache_key(), fallback.cache_key());
        assert_eq!(store.opens.replace(0), 1);
        assert!(Arc::ptr_eq(
            &preferred,
            &load(new_source, TextureKind::Prop, "tga")
        ));
        assert_eq!(store.opens.get(), 0);
    }
}
