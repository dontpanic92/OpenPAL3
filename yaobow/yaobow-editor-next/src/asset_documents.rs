use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, mpsc},
    thread,
};

use anyhow::{Context as _, Result};
use editor_core::preview::decode_texture;
pub use editor_core::{
    export::{ExportFormat, export_asset},
    preview::{StructuredPreview, read_audio, read_bounded},
};
use futures_channel::oneshot;
use gpui::RenderImage;
use gpui_kit::component::input::EditorState;
use mini_fs::MiniFs;
use radiance::video::VideoStream as _;
use texture_image as image;

use crate::{game_library::GameSession, radiance_viewport::ModelView};
use shared::GameType;
use shared::loaders::cegui::layout::LayoutFile;

type Job = Box<dyn FnOnce(&MiniFs) + Send>;

#[derive(Clone)]
pub struct AssetReader(mpsc::Sender<Job>);

impl AssetReader {
    pub async fn open(root: PathBuf, title: Option<GameType>) -> Result<(GameSession, Self)> {
        let (send_job, jobs) = mpsc::channel::<Job>();
        let (send_game, game) = oneshot::channel();
        // MiniFs and its archive readers stay on their owning thread.
        thread::Builder::new()
            .name("editor-assets".into())
            .spawn(move || match GameSession::open_installation(&root, title) {
                Ok((game, vfs)) => {
                    if send_game.send(Ok(game)).is_ok() {
                        for job in jobs {
                            job(&vfs);
                        }
                    }
                }
                Err(error) => {
                    let _ = send_game.send(Err(error));
                }
            })
            .context("start asset reader")?;
        Ok((
            game.await
                .context("asset reader stopped while opening game")??,
            Self(send_job),
        ))
    }

    pub async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&MiniFs) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (send, receive) = oneshot::channel();
        self.0
            .send(Box::new(move |vfs| {
                if !send.is_canceled() {
                    let _ = send.send(operation(vfs));
                }
            }))
            .map_err(|_| anyhow::anyhow!("asset reader is no longer running"))?;
        receive
            .await
            .context("asset reader stopped before completing the operation")?
    }
}

pub enum Preview {
    Metadata,
    Loading,
    Text(gpui::Entity<EditorState>),
    Texture(TexturePreview),
    Audio(AudioPreview),
    Video(std::rc::Rc<std::cell::RefCell<VideoPreview>>),
    Data(StructuredPreview),
    Layout(LayoutPreview),
    Model {
        surface: Arc<gpui_renderer_wgpu::WgpuGpuSurface>,
        view: std::rc::Rc<std::cell::RefCell<ModelView>>,
    },
    Failed(String),
}

pub struct LayoutPreview {
    pub layout: Arc<LayoutFile>,
    pub depth: Arc<[usize]>,
    pub selection: Rc<Cell<usize>>,
    pub show_artwork: Rc<Cell<bool>>,
    pub artwork: Result<Option<Arc<RenderImage>>, String>,
}

impl LayoutPreview {
    pub fn new(layout: LayoutFile, artwork: Result<Option<image::RgbaImage>>) -> Self {
        let mut depth = Vec::with_capacity(layout.windows.len());
        for window in &layout.windows {
            depth.push(window.parent.map_or(0, |parent| depth[parent as usize] + 1));
        }
        Self {
            layout: Arc::new(layout),
            depth: depth.into(),
            selection: Rc::new(Cell::new(0)),
            show_artwork: Rc::new(Cell::new(false)),
            artwork: artwork
                .and_then(|image| {
                    image
                        .map(|rgba| RenderImage::from_rgba(rgba).map(Arc::new))
                        .transpose()
                })
                .map_err(|error| format!("{error:#}")),
        }
    }
}

pub struct AudioPreview {
    pub source: std::rc::Rc<std::cell::RefCell<Box<dyn radiance::audio::AudioCustomDecoderSource>>>,
}

pub struct VideoPreview {
    pub stream: shared::video::VideoStreamBink,
    image: Option<(usize, Arc<RenderImage>)>,
    pub error: Option<String>,
}

impl VideoPreview {
    pub fn new(stream: shared::video::VideoStreamBink) -> Self {
        Self {
            stream,
            image: None,
            error: None,
        }
    }

    pub fn frame(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Option<Arc<RenderImage>> {
        if self.error.is_none() {
            if let Err(error) = self.refresh_frame(window, cx) {
                self.stream.stop();
                self.error = Some(format!("{error:#}"));
            }
        }
        self.image.as_ref().map(|(_, image)| image.clone())
    }

    fn refresh_frame(&mut self, window: &mut gpui::Window, cx: &mut gpui::App) -> Result<()> {
        let (index, width, height, pixels) = self.stream.rgba_frame()?;
        if self.image.as_ref().is_none_or(|(last, _)| *last != index) {
            let rgba = image::RgbaImage::from_raw(width, height, pixels.to_vec())
                .context("Invalid decoded video frame dimensions")?;
            let image = Arc::new(RenderImage::from_rgba(rgba)?);
            self.release_image(window, cx);
            self.image = Some((index, image));
        }
        Ok(())
    }

    pub fn release_image(&mut self, window: &mut gpui::Window, cx: &mut gpui::App) {
        if let Some((_, image)) = self.image.take() {
            cx.drop_image(image, Some(window));
        }
    }

    pub fn restart(&mut self) {
        if let Err(error) = self.stream.restart_rgba() {
            self.error = Some(format!("{error:#}"));
        }
    }
}

pub struct TexturePreview {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
}

pub fn preview_texture(
    vfs: &MiniFs,
    title: GameType,
    path: &str,
    format: image::ImageFormat,
) -> Result<TexturePreview> {
    let rgba = decode_texture(vfs, title, path, format)?;
    let (width, height) = rgba.dimensions();
    Ok(TexturePreview {
        image: Arc::new(RenderImage::from_rgba(rgba)?),
        width,
        height,
    })
}

pub struct Document {
    pub asset: usize,
    pub pinned: bool,
    pub preview: Preview,
    pub zoom: u32,
    pub task: Option<gpui::Task<()>>,
}

impl Document {
    pub fn new(asset: usize, pinned: bool) -> Self {
        Self {
            asset,
            pinned,
            preview: Preview::Metadata,
            zoom: 100,
            task: None,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires a local PAL4 installation"]
    fn inspects_stock_cegui_layout() -> anyhow::Result<()> {
        use editor_core::preview::{TextPreview, read_layout_artwork, read_text_preview};

        let root = std::env::var_os("YAOBOW_TEST_PAL4").context("set YAOBOW_TEST_PAL4")?;
        let (_, vfs) = GameSession::open(Path::new(&root))?;
        let path = "/gamedata/ui/layouts/portrait.xml";
        let TextPreview::Layout(layout) = read_text_preview(&vfs, path)? else {
            anyhow::bail!("expected a CEGUI layout");
        };
        let artwork =
            read_layout_artwork(&vfs, path, &layout)?.context("missing layout artwork")?;
        assert!(artwork.pixels().any(|pixel| pixel.0[3] != 0));
        let preview = LayoutPreview::new(layout, Ok(Some(artwork)));
        assert!(matches!(preview.artwork, Ok(Some(_))));
        assert!(preview.depth.iter().any(|depth| *depth > 0));
        assert!(
            preview
                .layout
                .windows
                .iter()
                .any(|node| !node.properties.is_empty())
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires a local PAL4 installation"]
    fn pal4_media_and_animation_data_previews() -> anyhow::Result<()> {
        use super::*;
        use radiance::{audio::AudioEngine, video::VideoStreamState};
        let root = std::env::var_os("YAOBOW_TEST_PAL4").context("set YAOBOW_TEST_PAL4")?;
        let (game, vfs) = GameSession::open(Path::new(&root))?;
        let fixture = |ext: &str| {
            game.index
                .assets
                .iter()
                .find(|asset| {
                    asset
                        .path
                        .rsplit_once('.')
                        .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(ext))
                })
                .with_context(|| format!("no {ext} fixture in PAL4"))
        };
        let audio = fixture("wav")?;
        let mut decoder = read_audio(&vfs, &audio.path, radiance::audio::Codec::Wav)?;
        assert!(
            decoder
                .fetch_samples()?
                .is_some_and(|samples| !samples.data.is_empty())
        );
        let engine = std::rc::Rc::new(radiance::audio::SoftwareAudioEngine::new_headless(48000));
        let mut source = engine.create_custom_decoder_source();
        source.set_relative(true);
        source.set_decoder(decoder);
        source.restart_with_looping(false);
        let mut output = [0.; 960];
        assert!((0..10).any(|_| {
            source.update();
            engine.mixer().render_stereo_f32(&mut output);
            output.iter().any(|&sample| sample != 0.)
        }));
        source.pause();
        engine.mixer().render_stereo_f32(&mut output);
        assert!(output.iter().all(|&sample| sample == 0.));
        source.stop();
        for (ext, format) in [("amf", DataFormat::Amf), ("anm", DataFormat::Anm)] {
            assert!(
                game.index
                    .assets
                    .iter()
                    .filter(|asset| {
                        asset
                            .path
                            .rsplit_once('.')
                            .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(ext))
                    })
                    .any(|asset| format
                        .read(&vfs, &asset.path)
                        .is_ok_and(|data| !data.rows.is_empty())),
                "no readable nonempty {ext} preview"
            );
        }
        let movie = fixture("bik")?;
        let data = read_bounded(&vfs, &movie.path, 256 * 1024 * 1024)?;
        let mut video =
            shared::video::VideoStreamBink::open_rgba(Box::new(io::Cursor::new(data)), engine)?;
        assert_eq!(video.get_state(), VideoStreamState::Paused);
        let (first, width, height, pixels) = video.rgba_frame()?;
        assert!(width > 0 && height > 0);
        assert_eq!(pixels.len(), (width * height * 4) as usize);
        video.resume();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while video.rgba_frame()?.0 == first && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        video.pause();
        let paused = video.rgba_frame()?.0;
        assert!(paused > first);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(video.rgba_frame()?.0, paused);
        video.restart_rgba()?;
        assert_eq!(video.rgba_frame()?.0, first);
        Ok(())
    }

    use super::*;
    use editor_core::preview::{DataFormat, audio_codec, read_text, texture_format};
    use mini_fs::{LocalFs, StoreExt};
    use std::{
        fs,
        io::{self, Read},
        path::Path,
    };

    fn export_original(vfs: &MiniFs, asset: &str, output: &Path, roots: &[PathBuf]) -> Result<()> {
        export_asset(
            vfs,
            GameType::PAL4,
            asset,
            output,
            roots,
            ExportFormat::Original,
        )
    }

    #[test]
    fn export_preserves_bytes_and_never_overwrites() -> Result<()> {
        let game = tempfile::tempdir()?;
        let dest = tempfile::tempdir()?;
        let root = game.path().canonicalize()?;
        fs::write(root.join("source"), [0, 255, 13, 10])?;
        let vfs = MiniFs::new(false).mount("/", LocalFs::new(&root));
        let roots = [root.clone()];
        let output = dest.path().join("copy");
        export_original(&vfs, "/source", &output, &roots)?;
        assert_eq!(fs::read(&output)?, [0, 255, 13, 10]);
        fs::write(&output, b"existing")?;
        assert!(export_original(&vfs, "/source", &output, &roots).is_err());
        assert_eq!(fs::read(output)?, b"existing");
        assert!(export_original(&vfs, "/source", &root.join("copy"), &roots).is_err());
        assert!(!root.join("copy").exists());
        Ok(())
    }

    #[test]
    fn tga_preview_preserves_color_and_dimensions() -> Result<()> {
        let files = tempfile::tempdir()?;
        image::RgbaImage::from_pixel(2, 1, image::Rgba([255, 1, 2, 255]))
            .save(files.path().join("source.TGA"))?;
        let vfs = MiniFs::new(false).mount("/", LocalFs::new(files.path()));
        let preview =
            preview_texture(&vfs, GameType::PAL4, "/source.TGA", image::ImageFormat::Tga)?;
        assert_eq!((preview.width, preview.height), (2, 1));
        assert_eq!(&preview.image.as_bytes(0).unwrap()[..4], &[2, 1, 255, 255]);
        Ok(())
    }

    #[test]
    fn png_conversion_preserves_rgba_and_does_not_replace_a_file() -> Result<()> {
        let files = tempfile::tempdir()?;
        let source = image::RgbaImage::from_pixel(2, 1, image::Rgba([255, 1, 2, 117]));
        source.save(files.path().join("source.tga"))?;
        let vfs = MiniFs::new(false).mount("/", LocalFs::new(files.path()));
        let output = files.path().join("copy.png");
        export_asset(
            &vfs,
            GameType::PAL4,
            "/source.tga",
            &output,
            &[],
            ExportFormat::Png,
        )?;
        assert_eq!(image::open(&output)?.into_rgba8(), source);
        assert!(
            export_asset(
                &vfs,
                GameType::PAL4,
                "/source.tga",
                &output,
                &[],
                ExportFormat::Png
            )
            .is_err()
        );
        assert_eq!(image::open(&output)?.into_rgba8(), source);
        Ok(())
    }

    #[test]
    fn pal3_dds_preview_and_png_export_flip_rows_only_for_pal3() -> Result<()> {
        let files = tempfile::tempdir()?;
        let mut dds = [0; 144];
        dds[..4].copy_from_slice(b"DDS ");
        for (offset, value) in [
            (4, 124_u32),
            (8, 0x81007),
            (12, 8),
            (16, 4),
            (20, 16),
            (76, 32),
            (80, 4),
            (108, 0x1000),
        ] {
            dds[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        dds[84..88].copy_from_slice(b"DXT1");
        dds[128..130].copy_from_slice(&0xf800_u16.to_le_bytes());
        dds[136..138].copy_from_slice(&0x001f_u16.to_le_bytes());
        fs::write(files.path().join("atlas.dds"), dds)?;
        let vfs = MiniFs::new(false).mount("/", LocalFs::new(files.path()));
        let path = "/atlas.dds";
        let preview = preview_texture(&vfs, GameType::PAL3, path, image::ImageFormat::Dds)?;
        assert_eq!((preview.width, preview.height), (4, 8));
        assert_eq!(&preview.image.as_bytes(0).unwrap()[..4], &[255, 0, 0, 255]);
        let output = files.path().join("atlas.png");
        export_asset(&vfs, GameType::PAL3, path, &output, &[], ExportFormat::Png)?;
        let exported = image::open(output)?.into_rgba8();
        assert_eq!(exported.get_pixel(0, 0).0, [0, 0, 255, 255]);
        assert_eq!(exported.get_pixel(0, 7).0, [255, 0, 0, 255]);
        let unflipped = decode_texture(&vfs, GameType::PAL3A, path, image::ImageFormat::Dds)?;
        assert_eq!(unflipped.get_pixel(0, 0).0, [255, 0, 0, 255]);
        Ok(())
    }

    #[test]
    fn swd_imd_rgba_previews_and_exports_without_changing_real_png() -> Result<()> {
        let files = tempfile::tempdir()?;
        let pixels = [10, 20, 30, 0, 40, 50, 60, 127];
        let expected = image::RgbaImage::from_raw(2, 1, pixels.to_vec()).unwrap();
        let name = b"imd.png";
        let mut imd = b"IMD ".to_vec();
        for field in [
            56 + name.len() as u32 + 12,
            0,
            5,
            0,
            0,
            2,
            1,
            0,
            0,
            12,
            0,
            0,
            0,
            name.len() as u32,
        ] {
            imd.extend(field.to_le_bytes());
        }
        imd.extend(name);
        imd.extend([1, 0, 0, 0, 30, 20, 10, 0, 60, 50, 40, 127]);
        imd.extend(1_u32.to_le_bytes());
        let archive = files.path().join("textures.imd");
        fs::write(&archive, imd)?;
        fs::write(files.path().join("truncated.png"), [2, 0, 0, 0, 1, 0, 0, 0])?;
        expected.save(files.path().join("real.png"))?;
        let vfs = MiniFs::new(false)
            .mount("/", LocalFs::new(files.path()))
            .mount("/Texture", packfs::imd::imd_fs::ImdFs::create(archive)?);
        let path = "/Texture/imd.png";
        for title in [GameType::SWD5, GameType::SWDHC, GameType::SWDCF] {
            let preview = preview_texture(&vfs, title, path, image::ImageFormat::Png)?;
            assert_eq!((preview.width, preview.height), (2, 1));
            assert_eq!(
                preview.image.as_bytes(0).unwrap(),
                &[30, 20, 10, 0, 60, 50, 40, 127]
            );
            let Some(format @ ExportFormat::Png) = ExportFormat::converted(title, path) else {
                panic!("SWD IMD texture should offer PNG export");
            };
            let output = files.path().join("export.png");
            export_asset(&vfs, title, path, &output, &[], format)?;
            assert_eq!(image::open(&output)?.into_rgba8(), expected);
            fs::remove_file(output)?;
        }
        let title = GameType::SWD5;
        assert_eq!(
            decode_texture(&vfs, title, "/real.png", image::ImageFormat::Png)?,
            expected
        );
        let error =
            decode_texture(&vfs, title, "/truncated.png", image::ImageFormat::Png).unwrap_err();
        assert!(format!("{error:#}").contains("does not match 2 x 1 RGBA"));
        assert!(ExportFormat::converted(GameType::PAL4, path).is_none());
        Ok(())
    }

    #[test]
    fn malformed_smp_returns_a_preview_error() -> Result<()> {
        let files = tempfile::tempdir()?;
        let mut cpk = [0; 128];
        cpk[..4].copy_from_slice(b"RST\x1a");
        fs::write(files.path().join("empty.smp"), cpk)?;
        cpk[20..24].copy_from_slice(&1_u32.to_le_bytes());
        let mut short = cpk.to_vec();
        for field in [0_u32, 0x10001, 0, 156, 0, 0, 0] {
            short.extend(field.to_le_bytes());
        }
        fs::write(files.path().join("short.smp"), short)?;
        let vfs = MiniFs::new(false).mount("/", LocalFs::new(files.path()));
        for path in ["/empty.smp", "/short.smp"] {
            let codec = audio_codec(path).context("SMP has no preview codec")?;
            let Err(error) = read_audio(&vfs, path, codec) else {
                panic!("malformed SMP should fail instead of opening a decoder");
            };
            assert!(error.to_string().contains(&format!("decode SMP {path}")));
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local PAL4 music assets"]
    fn pal4_smp_routes_to_audio_and_plays() -> Result<()> {
        use radiance::audio::AudioEngine;
        let root = std::env::var_os("YAOBOW_TEST_PAL4").context("set YAOBOW_TEST_PAL4")?;
        let (game, vfs) = GameSession::open(Path::new(&root))?;
        let asset = game
            .index
            .search("p56.smp", Some(editor_core::assets::AssetKind::Audio))
            .into_iter()
            .map(|id| &game.index.assets[id])
            .find(|asset| asset.name.eq_ignore_ascii_case("p56.smp"))
            .context("no p56.smp in the PAL4 audio catalog")?;
        let codec = audio_codec(&asset.path).context("SMP has no preview codec")?;
        let decoder = read_audio(&vfs, &asset.path, codec)?;
        let engine = radiance::audio::SoftwareAudioEngine::new_headless(48000);
        let mut source = engine.create_custom_decoder_source();
        source.set_relative(true);
        source.set_decoder(decoder);
        source.restart_with_looping(false);
        let mut output = [0.; 960];
        assert!((0..200).any(|_| {
            source.update();
            engine.mixer().render_stereo_f32(&mut output);
            output.iter().any(|&sample| sample != 0.)
        }));
        Ok(())
    }

    #[test]
    fn legacy_text_is_previewed_and_exported_without_losing_characters() -> Result<()> {
        let files = tempfile::tempdir()?;
        let text = "\u{4ed9}\u{5251}\r\n";
        let (gbk, _, errors) = encoding_rs::GBK.encode(text);
        assert!(!errors);
        fs::write(files.path().join("source.ini"), &gbk)?;
        fs::write(files.path().join("broken.ini"), [0xff, 0x00])?;
        let vfs = MiniFs::new(false).mount("/", LocalFs::new(files.path()));
        assert_eq!(read_text(&vfs, "/source.ini")?, text);
        let output = files.path().join("source.utf8.txt");
        export_asset(
            &vfs,
            GameType::PAL4,
            "/source.ini",
            &output,
            &[],
            ExportFormat::Utf8,
        )?;
        assert_eq!(fs::read(&output)?, text.as_bytes());
        let broken = files.path().join("broken.utf8.txt");
        assert!(
            export_asset(
                &vfs,
                GameType::PAL4,
                "/broken.ini",
                &broken,
                &[],
                ExportFormat::Utf8
            )
            .is_err()
        );
        assert!(!broken.exists());
        Ok(())
    }

    #[test]
    #[ignore = "requires a local PAL4 installation"]
    fn exports_a_textured_static_dff_as_a_self_contained_glb() -> Result<()> {
        let root = std::env::var_os("YAOBOW_TEST_PAL4").context("set YAOBOW_TEST_PAL4")?;
        let (game, vfs) = GameSession::open(Path::new(&root))?;
        let dest = tempfile::tempdir()?;
        let output = dest.path().join("prop.glb");
        let roots = [game.installation.root];
        export_asset(
            &vfs,
            GameType::PAL4,
            "/gamedata/palobject/YM11/YM11.dff",
            &output,
            &roots,
            ExportFormat::Glb,
        )?;
        let bytes = fs::read(&output)?;
        assert_eq!(&bytes[..8], b"glTF\x02\0\0\0");
        let length =
            |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        assert_eq!(length(8), bytes.len());
        let bin_offset = 20 + length(12);
        assert_eq!(&bytes[bin_offset + 4..bin_offset + 8], b"BIN\0");
        let json: serde_json::Value = serde_json::from_slice(&bytes[20..bin_offset])?;
        let primitive = json["meshes"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|mesh| mesh["primitives"].as_array().unwrap())
            .find(|primitive| primitive["attributes"]["TEXCOORD_0"].is_u64())
            .context("export has no textured primitive")?;
        assert!(primitive["attributes"]["POSITION"].is_u64());
        assert!(primitive["attributes"]["TEXCOORD_0"].is_u64());
        assert!(primitive["indices"].is_u64());
        assert!(json["nodes"][0]["matrix"].is_array());
        let material = &json["materials"][primitive["material"].as_u64().unwrap() as usize];
        let texture = &json["textures"]
            [material["pbrMetallicRoughness"]["baseColorTexture"]["index"]
                .as_u64()
                .context("material does not reference a base texture")? as usize];
        let embedded = &json["images"][texture["source"].as_u64().unwrap() as usize];
        assert_eq!(embedded["mimeType"], "image/png");
        assert!(embedded["uri"].is_null());
        let view = &json["bufferViews"][embedded["bufferView"].as_u64().unwrap() as usize];
        let start = bin_offset + 8 + view["byteOffset"].as_u64().unwrap_or(0) as usize;
        let end = start + view["byteLength"].as_u64().unwrap() as usize;
        assert!(
            image::load_from_memory_with_format(&bytes[start..end], image::ImageFormat::Png)?
                .width()
                > 0
        );

        let rejected = dest.path().join("actor.glb");
        let error = export_asset(
            &vfs,
            GameType::PAL4,
            "/gamedata/PALActor/101/101.dff",
            &rejected,
            &roots,
            ExportFormat::Glb,
        )
        .expect_err("static export must not silently strip the actor's skeleton");
        assert!(format!("{error:#}").contains("Skinned DFF"));
        assert!(!rejected.exists());
        Ok(())
    }

    #[test]
    #[ignore = "requires a local PAL4 installation"]
    fn previews_and_exports_a_pal4_archive_texture() -> Result<()> {
        let root = std::env::var_os("YAOBOW_TEST_PAL4").context("set YAOBOW_TEST_PAL4")?;
        let (game, vfs) = GameSession::open(Path::new(&root))?;
        let (asset, preview) = game
            .index
            .assets
            .iter()
            .filter(|asset| {
                !game
                    .installation
                    .root
                    .join(asset.path.trim_start_matches('/'))
                    .exists()
            })
            .filter_map(|asset| {
                let format = texture_format(&asset.path)?;
                Some((
                    asset,
                    preview_texture(&vfs, game.installation.title, &asset.path, format).ok()?,
                ))
            })
            .next()
            .context("no previewable texture found in the installed PAL4 archives")?;
        assert!(preview.width > 0 && preview.height > 0);
        let dest = tempfile::tempdir()?;
        let output = dest.path().join("texture");
        export_original(&vfs, &asset.path, &output, &[game.installation.root])?;
        let mut source = Vec::new();
        vfs.open(&asset.path)?.read_to_end(&mut source)?;
        assert_eq!(fs::read(output)?, source);
        Ok(())
    }
}
