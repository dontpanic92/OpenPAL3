use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
};

use anyhow::{Context as _, Result, ensure};
use futures_channel::oneshot;
use gpui::RenderImage;
use gpui_kit::component::input::EditorState;
use mini_fs::{MiniFs, StoreExt};
use radiance::video::VideoStream as _;
use texture_image as image;

use crate::{game_library::GameSession, radiance_viewport::ModelView};

type Job = Box<dyn FnOnce(&MiniFs) + Send>;

#[derive(Clone)]
pub struct AssetReader(mpsc::Sender<Job>);

impl AssetReader {
    pub async fn open(root: PathBuf) -> Result<(GameSession, Self)> {
        let (send_job, jobs) = mpsc::channel::<Job>();
        let (send_game, game) = oneshot::channel();
        // MiniFs and its archive readers stay on their owning thread.
        thread::Builder::new()
            .name("editor-assets".into())
            .spawn(move || match GameSession::open(&root) {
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
    Model {
        surface: Arc<gpui_renderer_wgpu::WgpuGpuSurface>,
        view: std::rc::Rc<std::cell::RefCell<ModelView>>,
    },
    Failed(String),
}

pub struct StructuredPreview {
    pub columns: [&'static str; 3],
    pub rows: Arc<[[String; 3]]>,
}

#[derive(Clone, Copy)]
pub enum DataFormat {
    Anm,
    Amf,
}

impl DataFormat {
    pub fn from_path(path: &str) -> Option<Self> {
        match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
            "anm" => Some(Self::Anm),
            "amf" => Some(Self::Amf),
            _ => None,
        }
    }

    pub fn read(self, vfs: &MiniFs, path: &str) -> Result<StructuredPreview> {
        let data = read_bounded(vfs, path, 32 * 1024 * 1024)?;
        Ok(match self {
            Self::Anm => StructuredPreview {
                columns: ["Action", "Duration (s)", "Keyframes"],
                rows: fileformats::rwbs::read_anm(&data)
                    .with_context(|| format!("decode {path}"))?
                    .iter()
                    .enumerate()
                    .map(|(index, action)| {
                        [
                            (index + 1).to_string(),
                            format!("{:.3}", action.duration),
                            action.keyframes.len().to_string(),
                        ]
                    })
                    .collect(),
            },
            Self::Amf => {
                use fileformats::{binrw::BinRead, pal4::amf::AmfFile};
                let file = AmfFile::read(&mut io::Cursor::new(data))
                    .with_context(|| format!("decode {path}"))?;
                StructuredPreview {
                    columns: ["Index", "Event", "Time (s)"],
                    rows: file
                        .events()
                        .iter()
                        .enumerate()
                        .map(|(index, event)| {
                            [
                                (index + 1).to_string(),
                                event.get_name(),
                                format!("{:.3}", event.get_tick()),
                            ]
                        })
                        .collect(),
                }
            }
        })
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

pub fn audio_codec(path: &str) -> Option<radiance::audio::Codec> {
    use radiance::audio::Codec::*;
    match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "mp3" => Some(Mp3),
        "ogg" => Some(Ogg),
        "wav" => Some(Wav),
        _ => None,
    }
}

pub fn read_audio(
    vfs: &MiniFs,
    path: &str,
    codec: radiance::audio::Codec,
) -> Result<Box<dyn radiance::audio::Decoder>> {
    let data = read_bounded(vfs, path, 128 * 1024 * 1024)?;
    let mut decoder = radiance::audio::create_decoder(data, codec);
    ensure!(
        decoder
            .fetch_samples()
            .context("decode the first audio frame")?
            .is_some_and(|samples| !samples.data.is_empty()),
        "This audio file contains no playable samples."
    );
    decoder.reset();
    Ok(decoder)
}

pub struct TexturePreview {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
}

pub fn texture_format(path: &str) -> Option<image::ImageFormat> {
    use image::ImageFormat::*;
    match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "bmp" => Some(Bmp),
        "dds" => Some(Dds),
        "jpeg" | "jpg" => Some(Jpeg),
        "png" => Some(Png),
        "tga" => Some(Tga),
        _ => None,
    }
}

pub fn preview_texture(
    vfs: &MiniFs,
    path: &str,
    format: image::ImageFormat,
) -> Result<TexturePreview> {
    let rgba = decode_texture(vfs, path, format)?;
    let (width, height) = rgba.dimensions();
    Ok(TexturePreview {
        image: Arc::new(RenderImage::from_rgba(rgba)?),
        width,
        height,
    })
}

pub(crate) fn read_bounded(vfs: &MiniFs, path: &str, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    vfs.open(path)
        .with_context(|| format!("open {path}"))?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {path}"))?;
    ensure!(
        bytes.len() as u64 <= limit,
        "{path} exceeds the {limit}-byte limit"
    );
    Ok(bytes)
}

fn decode_texture(
    vfs: &MiniFs,
    path: &str,
    format: image::ImageFormat,
) -> Result<image::RgbaImage> {
    let bytes = read_bounded(vfs, path, 128 * 1024 * 1024)?;
    let mut reader = image::ImageReader::with_format(io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    Ok(reader
        .decode()
        .with_context(|| format!("decode {path}"))?
        .into_rgba8())
}

pub fn is_text(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "asm" | "csv" | "h" | "ini" | "json" | "log" | "lua" | "txt" | "xml"
        )
    })
}

pub fn read_text(vfs: &MiniFs, path: &str) -> Result<String> {
    let bytes = read_bounded(vfs, path, 512 * 1024)?;
    let text = if let Some((encoding, bom_len)) = encoding_rs::Encoding::for_bom(&bytes) {
        encoding.decode_without_bom_handling_and_without_replacement(&bytes[bom_len..])
    } else if let Ok(text) = std::str::from_utf8(&bytes) {
        Some(text.into())
    } else {
        encoding_rs::GBK.decode_without_bom_handling_and_without_replacement(&bytes)
    }
    .with_context(|| format!("{path} is not valid UTF-8, BOM-marked Unicode, or GBK text"))?;
    ensure!(!text.contains('\0'), "{path} contains binary data");
    Ok(text.into_owned())
}

#[derive(Clone, Copy)]
pub enum ExportFormat {
    Original,
    Png,
    Utf8,
    Glb,
}

impl ExportFormat {
    pub fn converted(path: &str) -> Option<Self> {
        if texture_format(path).is_some_and(|format| format != image::ImageFormat::Png) {
            Some(Self::Png)
        } else if is_text(path) {
            Some(Self::Utf8)
        } else if Path::new(path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dff"))
        {
            Some(Self::Glb)
        } else {
            None
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Export Original…",
            Self::Png => "Export as PNG…",
            Self::Utf8 => "Export as UTF-8 Text…",
            Self::Glb => "Export as GLB (Static Model)…",
        }
    }

    pub fn suggested_name(self, name: &str) -> String {
        match self {
            Self::Original => name.to_owned(),
            Self::Png => Path::new(name)
                .with_extension("png")
                .to_string_lossy()
                .into_owned(),
            Self::Utf8 => Path::new(name)
                .with_extension("utf8.txt")
                .to_string_lossy()
                .into_owned(),
            Self::Glb => Path::new(name)
                .with_extension("glb")
                .to_string_lossy()
                .into_owned(),
        }
    }
}

pub fn export_asset(
    vfs: &MiniFs,
    asset: &str,
    output: &Path,
    roots: &[PathBuf],
    format: ExportFormat,
) -> Result<()> {
    let parent = output
        .parent()
        .context("export path has no parent")?
        .canonicalize()
        .with_context(|| format!("resolve the export folder for {}", output.display()))?;
    ensure!(
        !roots
            .iter()
            .any(|root| parent.ancestors().any(|folder| same_path(folder, root))),
        "Choose an export folder outside the game installation."
    );
    let name = output.file_name().context("export path has no filename")?;
    let mut temp = tempfile::NamedTempFile::new_in(&parent)?;
    match format {
        ExportFormat::Original => {
            let mut original = vfs.open(asset).with_context(|| format!("open {asset}"))?;
            io::copy(&mut original, &mut temp).with_context(|| format!("export {asset}"))?;
        }
        ExportFormat::Png => {
            let source = texture_format(asset).context("unsupported source texture format")?;
            decode_texture(vfs, asset, source)?
                .write_to(temp.as_file_mut(), image::ImageFormat::Png)
                .with_context(|| format!("encode {asset} as PNG"))?;
        }
        ExportFormat::Utf8 => {
            ensure!(is_text(asset), "unsupported source text format");
            temp.write_all(read_text(vfs, asset)?.as_bytes())
                .with_context(|| format!("encode {asset} as UTF-8"))?;
        }
        ExportFormat::Glb => {
            let bytes = read_bounded(vfs, asset, 128 * 1024 * 1024)?;
            let chunks = fileformats::rwbs::read_dff(&bytes)
                .with_context(|| format!("parse DFF {asset}"))?;
            let glb =
                shared::exporters::gltf::export_pal4_dff_to_glb(&chunks, vfs, Path::new(asset))
                    .with_context(|| format!("convert {asset} to GLB"))?;
            temp.write_all(&glb).context("write GLB")?;
        }
    }
    temp.persist_noclobber(parent.join(name)).with_context(|| {
        format!(
            "save {} (existing files are not overwritten)",
            output.display()
        )
    })?;
    Ok(())
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(any(target_os = "macos", windows)) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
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
    fn pal4_media_and_animation_data_previews() -> anyhow::Result<()> {
        use super::*;
        use radiance::{audio::AudioEngine, video::VideoStreamState};
        let root = std::env::var_os("YAOBOW_TEST_PAL4").context("set YAOBOW_TEST_PAL4")?;
        let (game, vfs) = GameSession::open(Path::new(&root))?;
        let fixture = |ext: &str| {
            game.assets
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
                game.assets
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
    use mini_fs::LocalFs;
    use std::fs;

    fn export_original(vfs: &MiniFs, asset: &str, output: &Path, roots: &[PathBuf]) -> Result<()> {
        export_asset(vfs, asset, output, roots, ExportFormat::Original)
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
        let preview = preview_texture(&vfs, "/source.TGA", texture_format("source.TGA").unwrap())?;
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
        export_asset(&vfs, "/source.tga", &output, &[], ExportFormat::Png)?;
        assert_eq!(image::open(&output)?.into_rgba8(), source);
        assert!(export_asset(&vfs, "/source.tga", &output, &[], ExportFormat::Png).is_err());
        assert_eq!(image::open(&output)?.into_rgba8(), source);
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
        export_asset(&vfs, "/source.ini", &output, &[], ExportFormat::Utf8)?;
        assert_eq!(fs::read(&output)?, text.as_bytes());
        let broken = files.path().join("broken.utf8.txt");
        assert!(export_asset(&vfs, "/broken.ini", &broken, &[], ExportFormat::Utf8).is_err());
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
        let roots = [game.root];
        export_asset(
            &vfs,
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
            .assets
            .iter()
            .filter(|asset| !game.root.join(asset.path.trim_start_matches('/')).exists())
            .filter_map(|asset| {
                let format = texture_format(&asset.path)?;
                Some((asset, preview_texture(&vfs, &asset.path, format).ok()?))
            })
            .next()
            .context("no previewable texture found in the installed PAL4 archives")?;
        assert!(preview.width > 0 && preview.height > 0);
        let dest = tempfile::tempdir()?;
        let output = dest.path().join("texture");
        export_original(&vfs, &asset.path, &output, &[game.root])?;
        let mut source = Vec::new();
        vfs.open(&asset.path)?.read_to_end(&mut source)?;
        assert_eq!(fs::read(output)?, source);
        Ok(())
    }
}
