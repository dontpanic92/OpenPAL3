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
    Cvd,
    Menu,
    #[cfg(any(vulkan, vitagl, wgpu_web))]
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

    pub(super) fn candidates(&self) -> [&Path; 2] {
        [&self.dds, &self.authored]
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
            TextureKind::Cvd => true,
            TextureKind::Geom => cfg!(any(vulkan, vitagl, wgpu_web)),
            #[cfg(any(vulkan, vitagl, wgpu_web))]
            TextureKind::Baked => true,
            TextureKind::Menu | TextureKind::Lightmap => false,
        };
        let auto_only = matches!(kind, TextureKind::Lightmap);
        let native_cvd = matches!(kind, TextureKind::Cvd);
        let flip_tga = native_cvd || matches!(kind, TextureKind::Menu);
        let white_if_missing = match kind {
            #[cfg(any(vulkan, vitagl, wgpu_web))]
            TextureKind::Baked => true,
            TextureKind::Lightmap => true,
            _ => false,
        };
        let decode = |mut file: File| {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            let decoded = image::load_from_memory(&bytes);
            let tga = decoded.is_err() && !auto_only;
            Ok(decoded
                .or_else(|error| {
                    if auto_only {
                        log::error!("Cannot load texture: {error}");
                        Err(error)
                    } else {
                        image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
                    }
                })
                .ok()
                .map(|img| {
                    let mut image = img.to_rgba8();
                    if flip_tga && tga {
                        // gbImage2D keeps TGA rows bottom-up (1001eedc), unlike DDS.
                        image::imageops::flip_vertical_in_place(&mut image);
                    }
                    if native_cvd && tga {
                        // CVD expands premultiplied RGB (1001e822).
                        for pixel in image.pixels_mut() {
                            let alpha = u32::from(pixel[3]);
                            if alpha > 0 && alpha < 255 {
                                for channel in &mut pixel.0[..3] {
                                    *channel = (u32::from(*channel) * 255 / alpha).min(255) as u8;
                                }
                            }
                        }
                    }
                    image
                }))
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
        if source.scope.is_some() || flip_tga {
            let scope = source.scope.unwrap_or(0);
            let key = format!(
                "{scope}:{auto_only}:{native_cvd}:{flip_tga}:{:?}:{:?}",
                self.dds, self.authored
            );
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

    #[cfg(any(vulkan, vitagl, wgpu_web))]
    pub(super) fn authored(&self) -> &Path {
        &self.authored
    }

    #[cfg(any(vulkan, vitagl, wgpu_web))]
    pub(super) fn is_dxt3(&self, vfs: &MiniFs) -> io::Result<bool> {
        self.resolve(vfs).is_dxt3(vfs)
    }
}

impl TextureProbe {
    fn open(&self, vfs: &MiniFs) -> io::Result<File> {
        self.opened.take().map_or_else(|| vfs.open(&self.path), Ok)
    }

    #[cfg(any(vulkan, vitagl, wgpu_web))]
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
    #[cfg(vulkan)]
    fn cvd_tga_matches_native_bottom_up_rows_and_alpha_expansion_without_aliasing_props() {
        for top_down in [false, true] {
            let mut tga = vec![0; 18];
            tga[2] = 2;
            tga[12] = 1;
            tga[14] = 2;
            tga[16] = 32;
            tga[17] = 8 | if top_down { 0x20 } else { 0 };
            let bottom = [10, 20, 40, 128];
            let top = [60, 80, 100, 255];
            for pixel in if top_down {
                [top, bottom]
            } else {
                [bottom, top]
            } {
                tga.extend_from_slice(&pixel);
            }
            let mut files = RamFs::new();
            files.touch("fixture.tga", tga.as_slice());
            let vfs = MiniFs::new(true).mount("/", files);
            let request = TextureRequest::dds_first("/fixture.tga".into());
            for cvd_first in [false, true] {
                let source = TextureSource::new(&vfs, Some(TextureSource::new_scope()));
                let kinds = if cvd_first {
                    [TextureKind::Cvd, TextureKind::Geom]
                } else {
                    [TextureKind::Geom, TextureKind::Cvd]
                };
                let textures = kinds.map(|kind| request.load(source, kind, true).unwrap());
                assert_ne!(textures[0].cache_key(), textures[1].cache_key());
                let cvd = &textures[usize::from(!cvd_first)];
                cvd.with_image(|image| {
                    let image = image.unwrap();
                    assert_eq!(image.get_pixel(0, 0).0, [79, 39, 19, 128]);
                    assert_eq!(image.get_pixel(0, 1).0, [100, 80, 60, 255]);
                });
                let prop = &textures[usize::from(cvd_first)];
                prop.with_image(|image| {
                    assert_eq!(image.unwrap().get_pixel(0, 0).0, [100, 80, 60, 255]);
                    assert_eq!(image.unwrap().get_pixel(0, 1).0, [40, 20, 10, 128]);
                });
            }
        }
    }

    #[test]
    #[cfg(vulkan)]
    fn menu_tga_matches_native_bottom_up_rows_without_aliasing_props() {
        let mut tga = vec![0; 18];
        tga[2] = 2;
        tga[12] = 1;
        tga[14] = 2;
        tga[16] = 32;
        tga[17] = 8;
        let bottom = [10, 20, 40, 128];
        let top = [60, 80, 100, 255];
        tga.extend_from_slice(&bottom);
        tga.extend_from_slice(&top);
        let mut files = RamFs::new();
        files.touch("antique.tga", tga.as_slice());
        let vfs = MiniFs::new(true).mount("/", files);
        let request = TextureRequest::dds_first("/antique.tga".into());
        let source = TextureSource::new(&vfs, Some(TextureSource::new_scope()));
        let menu = request.load(source, TextureKind::Menu, true).unwrap();
        let prop = request.load(source, TextureKind::Geom, true).unwrap();
        assert_ne!(menu.cache_key(), prop.cache_key());
        menu.with_image(|image| {
            let image = image.unwrap();
            assert_eq!(image.get_pixel(0, 0).0, [20, 10, 5, 128]);
            assert_eq!(image.get_pixel(0, 1).0, [100, 80, 60, 255]);
        });
        prop.with_image(|image| {
            let image = image.unwrap();
            assert_eq!(image.get_pixel(0, 0).0, [100, 80, 60, 255]);
            assert_eq!(image.get_pixel(0, 1).0, [40, 20, 10, 128]);
        });
    }

    #[test]
    #[cfg(vulkan)]
    fn cvd_dds_keeps_authored_rows_and_straight_alpha() {
        let mut dds = vec![0; 128];
        dds[..4].copy_from_slice(b"DDS ");
        for (offset, value) in [
            (4, 124_u32),
            (8, 0x1007),
            (12, 4),
            (16, 4),
            (76, 32),
            (80, 4),
            (108, 0x1000),
        ] {
            dds[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        dds[84..88].copy_from_slice(b"DXT3");
        dds.extend_from_slice(&[0x88; 8]);
        dds.extend_from_slice(&0x8410_u16.to_le_bytes());
        dds.extend_from_slice(&0x001f_u16.to_le_bytes());
        dds.extend_from_slice(&[0x00, 0x55, 0xaa, 0xff]);
        let mut files = RamFs::new();
        files.touch("cvd-native-dds-fixture.dds", dds.as_slice());
        let vfs = MiniFs::new(true).mount("/", files);
        // The unscoped/editor path must also isolate CVD normalization.
        let source = TextureSource::new(&vfs, None);
        let request = TextureRequest::dds_first("/cvd-native-dds-fixture.tga".into());
        let cvd = request.load(source, TextureKind::Cvd, true).unwrap();
        let prop = request.load(source, TextureKind::Geom, true).unwrap();
        cvd.with_image(|cvd| {
            prop.with_image(|prop| {
                let cvd = cvd.unwrap();
                assert_eq!(cvd.dimensions(), (4, 4));
                assert_eq!(cvd, prop.unwrap());
                assert_eq!(cvd.get_pixel(0, 0).0[3], 136);
                assert_ne!(cvd.get_pixel(0, 0), cvd.get_pixel(0, 3));
            })
        });
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_CVD_TEXTURE_ORACLE native BGRA readback"]
    fn shipped_turtle_cvd_texture_matches_original_image_loader() {
        let path =
            Path::new(&std::env::var("PAL3_ASSET_PATH").unwrap()).join("basedata/basedata.cpk");
        let vfs = MiniFs::new(true).mount("/", packfs::cpk::CpkFs::new(path).unwrap());
        let source = TextureSource::new(&vfs, Some(TextureSource::new_scope()));
        let texture = TextureRequest::dds_first("/object/wz06.tga".into())
            .load(source, TextureKind::Cvd, true)
            .unwrap();
        let mut native = std::fs::read(std::env::var("PAL3_CVD_TEXTURE_ORACLE").unwrap()).unwrap();
        for pixel in native.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        texture.with_image(|image| {
            let image = image.unwrap();
            assert_eq!(image.dimensions(), (512, 512));
            assert_eq!(image.as_raw(), &native);
        });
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
        let missing = load(source, TextureKind::Cvd, "tga");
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
        let fallback = load(source, TextureKind::Cvd, "tga");
        assert!(fallback.is_loaded());
        assert_eq!(fallback.name(), "/test/logical/wall.tga");
        assert_eq!(store.opens.replace(0), 2);
        assert!(Arc::ptr_eq(
            &fallback,
            &load(source, TextureKind::Cvd, "tga")
        ));
        assert_eq!(store.opens.get(), 0);

        let premultiplied = load(source, TextureKind::Menu, "tga");
        assert_ne!(fallback.cache_key(), premultiplied.cache_key());
        assert_eq!(
            premultiplied.with_image(|image| image.unwrap().get_pixel(0, 0).0),
            [128, 0, 0, 128]
        );
        assert!(!load(source, TextureKind::Cvd, "bmp").is_loaded());

        store.files.borrow_mut().touch("test/logical/wall.dds", tga);
        let new_source = TextureSource::new(&vfs, Some(TextureSource::new_scope()));
        store.fail_dds.set(true);
        let temporary_fallback = load(new_source, TextureKind::Cvd, "tga");
        assert_eq!(temporary_fallback.name(), "/test/logical/wall.tga");
        store.fail_dds.set(false);
        store.opens.set(0);
        let preferred = load(new_source, TextureKind::Cvd, "tga");
        assert_eq!(preferred.name(), "/test/logical/wall.dds");
        assert_ne!(preferred.cache_key(), fallback.cache_key());
        assert_eq!(store.opens.replace(0), 1);
        assert!(Arc::ptr_eq(
            &preferred,
            &load(new_source, TextureKind::Cvd, "tga")
        ));
        assert_eq!(store.opens.get(), 0);
    }
}
