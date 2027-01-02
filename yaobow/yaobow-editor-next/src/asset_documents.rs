use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
};

use anyhow::{Context as _, Result, ensure};
use futures_channel::oneshot;
use gpui::RenderImage;
use mini_fs::{MiniFs, StoreExt};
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
    Texture(TexturePreview),
    Model {
        surface: Arc<gpui_renderer_wgpu::WgpuGpuSurface>,
        view: std::rc::Rc<std::cell::RefCell<ModelView>>,
    },
    Failed(String),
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
    const MAX_TEXTURE_BYTES: u64 = 128 * 1024 * 1024;
    let mut bytes = Vec::new();
    vfs.open(path)
        .with_context(|| format!("open {path}"))?
        .take(MAX_TEXTURE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {path}"))?;
    ensure!(
        bytes.len() as u64 <= MAX_TEXTURE_BYTES,
        "{path} is too large to preview"
    );
    let mut reader = image::ImageReader::with_format(io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    let rgba = reader
        .decode()
        .with_context(|| format!("decode {path}"))?
        .into_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(TexturePreview {
        image: Arc::new(RenderImage::from_rgba(rgba)?),
        width,
        height,
    })
}

pub fn export_original(vfs: &MiniFs, asset: &str, output: &Path, roots: &[PathBuf]) -> Result<()> {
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
    let mut original = vfs.open(asset).with_context(|| format!("open {asset}"))?;
    let mut temp = tempfile::NamedTempFile::new_in(&parent)?;
    io::copy(&mut original, &mut temp).with_context(|| format!("export {asset}"))?;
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
    use super::*;
    use mini_fs::LocalFs;
    use std::fs;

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
