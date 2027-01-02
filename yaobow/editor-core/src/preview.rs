use std::{
    io::{self, Read},
    path::Path,
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use fileformats::rwbs::{self, anm::AnmAction, clump::Clump, world::World};
use mini_fs::{MiniFs, StoreExt};
use shared::GameType;
use shared::loaders::cegui::{
    layout::{LayoutFile, looks_like_gui_layout, parse_layout_bytes},
    ui_layout_handle::compose_static_artwork,
};
use texture_image as image;

use crate::pal3::Pal3ModelFormat;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PreviewPolicy {
    Library,
    Legacy,
}

pub enum PreviewKind {
    Unsupported,
    Text,
    Texture(image::ImageFormat),
    Audio(radiance::audio::Codec),
    Video,
    Data(DataFormat),
    Model(ModelFormat),
    Structured,
}

pub enum ModelFormat {
    Pal3(Pal3ModelFormat),
    Dff,
    Bsp,
    Anm,
}

pub fn classify(title: GameType, path: &str, policy: PreviewPolicy) -> PreviewKind {
    let Some(ext) = extension(path) else {
        return PreviewKind::Unsupported;
    };
    let legacy = policy == PreviewPolicy::Legacy;
    if let Some(format) = texture_format(path)
        && (!legacy || matches!(ext.as_str(), "tga" | "png" | "dds"))
    {
        return PreviewKind::Texture(format);
    }
    if let Some(codec) = audio_codec(path) {
        return PreviewKind::Audio(codec);
    }
    if ext == "bik" {
        return PreviewKind::Video;
    }
    if if legacy {
        matches!(
            ext.as_str(),
            "h" | "asm" | "ini" | "txt" | "conf" | "cfg" | "log" | "lua"
        )
    } else {
        is_text(path)
    } {
        return PreviewKind::Text;
    }
    if let Some(format) = Pal3ModelFormat::from_extension(&ext)
        && (legacy || title.is_pal3_family())
    {
        return PreviewKind::Model(ModelFormat::Pal3(format));
    }
    if legacy || title == GameType::PAL4 {
        match ext.as_str() {
            "dff" => return PreviewKind::Model(ModelFormat::Dff),
            "bsp" => return PreviewKind::Model(ModelFormat::Bsp),
            "anm" if legacy => return PreviewKind::Model(ModelFormat::Anm),
            _ => {}
        }
    }
    if legacy && matches!(ext.as_str(), "scn" | "nav" | "sce" | "nod" | "tli") {
        return PreviewKind::Structured;
    }
    if !legacy
        && title == GameType::PAL4
        && let Some(data) = DataFormat::from_path(path)
    {
        return PreviewKind::Data(data);
    }
    PreviewKind::Unsupported
}

pub(crate) fn extension(path: &str) -> Option<String> {
    Some(Path::new(path).extension()?.to_str()?.to_ascii_lowercase())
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
        Ok(match self {
            Self::Anm => StructuredPreview {
                columns: ["Action", "Duration (s)", "Keyframes"],
                rows: read_anm(vfs, path)?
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
                let data = read_bounded(vfs, path, 32 * 1024 * 1024)?;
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

pub fn read_anm(vfs: &MiniFs, path: &str) -> Result<Vec<AnmAction>> {
    let data = read_bounded(vfs, path, 32 * 1024 * 1024)?;
    rwbs::read_anm(&data).with_context(|| format!("decode animation {path}"))
}

pub fn read_anm_tracks(
    vfs: &MiniFs,
    path: &str,
) -> Result<Option<Vec<Vec<radiance::components::mesh::skinned_mesh::AnimKeyFrame>>>> {
    read_anm(vfs, path)?
        .first()
        .map(shared::loaders::anm::try_load_anm_action)
        .transpose()
}

pub fn read_bsp(vfs: &MiniFs, path: &str) -> Result<Vec<World>> {
    let data = read_bounded(vfs, path, 128 * 1024 * 1024)?;
    rwbs::read_bsp(&data).with_context(|| format!("parse BSP {path}"))
}

pub fn read_dff(vfs: &MiniFs, path: &str) -> Result<Vec<Clump>> {
    let data = read_bounded(vfs, path, 128 * 1024 * 1024)?;
    rwbs::read_dff(&data).with_context(|| format!("parse DFF {path}"))
}

pub fn read_preview_dff(vfs: &MiniFs, path: &str) -> Result<Vec<Clump>> {
    let chunks = read_dff(vfs, path)?;
    ensure!(
        chunks.iter().any(|chunk| !chunk.atomics.is_empty()),
        "This DFF does not contain any meshes."
    );
    for chunk in &chunks {
        ensure!(
            chunk.atomics.iter().all(|atomic| {
                (atomic.frame as usize) < chunk.frames.len()
                    && (atomic.geometry as usize) < chunk.geometries.len()
            }),
            "{path} has an invalid mesh reference",
        );
        ensure!(
            chunk
                .frames
                .iter()
                .all(|frame| frame.parent < chunk.frames.len() as i32),
            "{path} has an invalid frame parent",
        );
    }
    Ok(chunks)
}

pub fn audio_codec(path: &str) -> Option<radiance::audio::Codec> {
    use radiance::audio::Codec::*;
    match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "mp3" | "smp" => Some(Mp3),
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
    let data = read_audio_bytes(vfs, path)?;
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

pub fn read_audio_bytes(vfs: &MiniFs, path: &str) -> Result<Vec<u8>> {
    let data = read_bounded(vfs, path, 128 * 1024 * 1024)?;
    if extension(path).as_deref() == Some("smp") {
        shared::loaders::smp::load_smp(data).with_context(|| format!("decode SMP {path}"))
    } else {
        Ok(data)
    }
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

pub fn read_bounded(vfs: &MiniFs, path: &str, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    vfs.open(path)
        .with_context(|| format!("open {path}"))?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {path}"))?;
    ensure!(
        bytes.len() as u64 <= limit,
        "{path} exceeds the {limit}-byte limit"
    );
    Ok(bytes)
}

const MAX_TEXTURE_DIMENSION: u32 = 8192;

pub(crate) fn is_swd_png(title: GameType, format: image::ImageFormat) -> bool {
    format == image::ImageFormat::Png
        && matches!(title, GameType::SWD5 | GameType::SWDHC | GameType::SWDCF)
}

pub fn decode_texture(
    vfs: &MiniFs,
    title: GameType,
    path: &str,
    format: image::ImageFormat,
) -> Result<image::RgbaImage> {
    decode_texture_with_policy(vfs, title, path, format, PreviewPolicy::Library)
}

pub fn decode_texture_with_policy(
    vfs: &MiniFs,
    title: GameType,
    path: &str,
    format: image::ImageFormat,
    policy: PreviewPolicy,
) -> Result<image::RgbaImage> {
    let bytes = read_bounded(vfs, path, 128 * 1024 * 1024)?;
    let mut rgba = if is_swd_png(title, format) {
        match image::guess_format(&bytes) {
            Ok(actual @ (image::ImageFormat::Png | image::ImageFormat::Dds)) => {
                decode_image(&bytes, actual)
            }
            _ => {
                let (width, height, pixels) =
                    shared::loaders::swd_imd_rgba(&bytes, MAX_TEXTURE_DIMENSION)
                        .with_context(|| format!("decode SWD texture {path}"))?;
                return image::RgbaImage::from_raw(width, height, pixels.to_vec())
                    .with_context(|| format!("invalid IMD RGBA texture {path}"));
            }
        }
    } else if policy == PreviewPolicy::Legacy {
        image::guess_format(&bytes)
            .and_then(|actual| decode_image(&bytes, actual))
            .or_else(|_| decode_image(&bytes, image::ImageFormat::Tga))
    } else {
        decode_image(&bytes, format)
    }
    .with_context(|| format!("decode {path}"))?;
    if title == GameType::PAL3 && format == image::ImageFormat::Dds {
        image::imageops::flip_vertical_in_place(&mut rgba);
    }
    Ok(rgba)
}

fn decode_image(bytes: &[u8], format: image::ImageFormat) -> image::ImageResult<image::RgbaImage> {
    let mut reader = image::ImageReader::with_format(io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_TEXTURE_DIMENSION);
    limits.max_image_height = Some(MAX_TEXTURE_DIMENSION);
    reader.limits(limits);
    Ok(reader.decode()?.into_rgba8())
}

pub fn is_text(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "asm" | "csv" | "h" | "ini" | "json" | "log" | "lua" | "txt" | "xml"
        )
    })
}

const TEXT_LIMIT: u64 = 512 * 1024;
const LAYOUT_PREFIX: usize = 512;

pub enum TextPreview {
    Plain(String),
    Layout(LayoutFile),
}

pub fn is_ui_layout(vfs: &MiniFs, path: &str) -> Result<bool> {
    let mut prefix = Vec::new();
    vfs.open(path)
        .with_context(|| format!("open {path}"))?
        .take(LAYOUT_PREFIX as u64)
        .read_to_end(&mut prefix)
        .with_context(|| format!("read the XML header of {path}"))?;
    Ok(layout_header(path, &prefix))
}

pub fn read_ui_layout(vfs: &MiniFs, path: &str) -> Result<Option<LayoutFile>> {
    read_layout(path, &read_bounded(vfs, path, 4 * 1024 * 1024)?)
}

pub fn read_layout_artwork(
    vfs: &MiniFs,
    path: &str,
    layout: &LayoutFile,
) -> Result<Option<image::RgbaImage>> {
    compose_static_artwork(vfs, path, layout)?
        .map(|rgba| {
            image::RgbaImage::from_raw(rgba.width(), rgba.height(), rgba.into_raw())
                .context("invalid CEGUI artwork pixel data")
        })
        .transpose()
}

pub fn read_text_preview(vfs: &MiniFs, path: &str) -> Result<TextPreview> {
    let bytes = read_bounded(vfs, path, TEXT_LIMIT)?;
    match read_layout(path, &bytes)? {
        Some(layout) => Ok(TextPreview::Layout(layout)),
        None => decode_text(path, &bytes).map(TextPreview::Plain),
    }
}

fn layout_header(path: &str, bytes: &[u8]) -> bool {
    extension(path).as_deref() == Some("xml")
        && looks_like_gui_layout(&bytes[..bytes.len().min(LAYOUT_PREFIX)])
}

fn read_layout(path: &str, bytes: &[u8]) -> Result<Option<LayoutFile>> {
    layout_header(path, bytes)
        .then(|| parse_layout_bytes(bytes).with_context(|| format!("parse CEGUI layout {path}")))
        .transpose()
}

pub fn read_text(vfs: &MiniFs, path: &str) -> Result<String> {
    decode_text(path, &read_bounded(vfs, path, TEXT_LIMIT)?)
}

fn decode_text(path: &str, bytes: &[u8]) -> Result<String> {
    let text = if encoding_rs::Encoding::for_bom(bytes).is_some() {
        decode_unicode(bytes)
    } else {
        decode_unicode(bytes)
            .or_else(|| encoding_rs::GBK.decode_without_bom_handling_and_without_replacement(bytes))
    }
    .with_context(|| format!("{path} is not valid UTF-8, BOM-marked Unicode, or GBK text"))?;
    ensure!(!text.contains('\0'), "{path} contains binary data");
    Ok(text.into_owned())
}

fn decode_unicode(bytes: &[u8]) -> Option<std::borrow::Cow<'_, str>> {
    if let Some((encoding, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        encoding.decode_without_bom_handling_and_without_replacement(&bytes[bom_len..])
    } else {
        std::str::from_utf8(bytes).ok().map(Into::into)
    }
}

#[cfg(feature = "legacy-text")]
pub fn read_legacy_text(vfs: &MiniFs, path: &str) -> Result<String> {
    let bytes = read_bounded(vfs, path, 128 * 1024 * 1024)?;
    if let Some(text) = decode_unicode(&bytes) {
        return Ok(text.into_owned());
    }
    let (charset, _, _) = chardet::detect(&bytes);
    let encoding = encoding_rs::Encoding::for_label(chardet::charset2encoding(&charset).as_bytes())
        .unwrap_or(encoding_rs::GBK);
    let (text, had_errors) = encoding.decode_without_bom_handling(&bytes);
    Ok(if had_errors {
        text.replace('\u{FFFD}', "")
    } else {
        text.into_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mini_fs::LocalFs;

    #[test]
    fn static_layout_artwork_blends_in_draw_order_and_clips_to_canvas() -> Result<()> {
        let files = tempfile::tempdir()?;
        let sets = files.path().join("ui/imagesets");
        std::fs::create_dir_all(&sets)?;
        std::fs::write(
            sets.join("atlas.imageset"),
            r#"
            <Imageset Name="atlas" Imagefile="atlas.png" NativeHorzRes="2" NativeVertRes="1">
                <Image Name="base" XPos="0" YPos="0" Width="1" Height="1"/>
                <Image Name="overlay" XPos="1" YPos="0" Width="1" Height="1"/>
            </Imageset>"#,
        )?;
        image::RgbaImage::from_raw(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 128])
            .context("create synthetic atlas")?
            .save(sets.join("atlas.png"))?;
        let layout = parse_layout_bytes(
            br#"
            <GUILayout><Window Type="DefaultWindow" Name="Root">
                <Property Name="Image" Value="set:atlas image:base"/>
                <Window Type="StaticImage" Name="Overlay">
                    <Property Name="Image" Value="set:atlas image:overlay"/>
                    <Property Name="UnifiedAreaRect" Value="{{0,-1},{0,0},{0,1},{0,1}}"/>
                </Window>
                <Window Type="StaticImage" Name="Hidden">
                    <Property Name="Image" Value="set:atlas image:overlay"/>
                    <Property Name="Visible" Value="False"/>
                </Window>
            </Window></GUILayout>"#,
        )?;
        let vfs = MiniFs::new(false).mount("/", LocalFs::new(files.path()));
        let art = read_layout_artwork(&vfs, "/ui/layouts/sample.xml", &layout)?
            .context("expected composited artwork")?;
        assert_eq!(art.dimensions(), (2, 1));
        assert_eq!(art.get_pixel(1, 0).0, [255, 0, 0, 255]);
        let [red, green, blue, alpha] = art.get_pixel(0, 0).0;
        assert!(red.abs_diff(127) <= 1 && blue.abs_diff(128) <= 1);
        assert_eq!(green, 0);
        assert!(alpha >= 254);
        Ok(())
    }

    #[test]
    fn xml_preview_distinguishes_layouts_from_text_and_reports_broken_layouts() -> Result<()> {
        let files = tempfile::tempdir()?;
        let layout = r#"<?xml version="1.0"?><!-- header -->
            <GUILayout><Window Type="DefaultWindow" Name="Root">
            <Window Type="StaticText" Name="Label"><Property Name="Text" Value="Hello"/>
            </Window></Window></GUILayout>"#;
        std::fs::write(files.path().join("valid.XML"), layout)?;
        std::fs::write(files.path().join("other.xml"), "<Imageset/>")?;
        std::fs::write(files.path().join("broken.xml"), "<GUILayout><Window>")?;
        let vfs = MiniFs::new(false).mount("/", LocalFs::new(files.path()));
        assert!(is_ui_layout(&vfs, "/valid.XML")?);
        assert!(!is_ui_layout(&vfs, "/other.xml")?);
        let TextPreview::Layout(parsed) = read_text_preview(&vfs, "/valid.XML")? else {
            anyhow::bail!("expected a layout");
        };
        assert_eq!(parsed.windows[1].parent, Some(0));
        assert_eq!(parsed.windows[1].text.as_deref(), Some("Hello"));
        assert!(
            matches!(read_text_preview(&vfs, "/other.xml")?, TextPreview::Plain(text) if text == "<Imageset/>")
        );
        assert!(read_ui_layout(&vfs, "/broken.xml").is_err());
        assert_eq!(read_text(&vfs, "/valid.XML")?, layout);
        Ok(())
    }

    #[test]
    fn preview_policies_preserve_frontend_capabilities() {
        use PreviewPolicy::{Legacy, Library};
        assert!(matches!(
            classify(GameType::PAL4, "/idle.ANM", Library),
            PreviewKind::Data(DataFormat::Anm)
        ));
        assert!(matches!(
            classify(GameType::PAL4, "/idle.ANM", Legacy),
            PreviewKind::Model(ModelFormat::Anm)
        ));
        assert!(matches!(
            classify(GameType::PAL4, "/layout.xml", Legacy),
            PreviewKind::Unsupported
        ));
        assert!(matches!(
            classify(GameType::PAL5, "/layout.xml", Library),
            PreviewKind::Text
        ));
    }

    #[test]
    fn legacy_image_preview_accepts_a_tga_named_png() -> Result<()> {
        let files = tempfile::tempdir()?;
        let rgba = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 7, 9, 117]));
        rgba.save_with_format(files.path().join("texture.png"), image::ImageFormat::Tga)?;
        let vfs = MiniFs::new(false).mount("/", LocalFs::new(files.path()));
        assert_eq!(
            decode_texture_with_policy(
                &vfs,
                GameType::PAL4,
                "/texture.png",
                image::ImageFormat::Png,
                PreviewPolicy::Legacy,
            )?,
            rgba,
        );
        assert!(
            decode_texture(
                &vfs,
                GameType::PAL4,
                "/texture.png",
                image::ImageFormat::Png
            )
            .is_err()
        );
        Ok(())
    }
}
