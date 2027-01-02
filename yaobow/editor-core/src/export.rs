use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use mini_fs::{MiniFs, StoreExt};
use shared::GameType;
use texture_image as image;

use crate::preview::{
    ModelFormat, PreviewKind, PreviewPolicy, classify, decode_texture, is_swd_png, is_text,
    read_dff, read_text, texture_format,
};

#[derive(Clone, Copy)]
pub enum ExportFormat {
    Original,
    Png,
    Utf8,
    Glb,
}

impl ExportFormat {
    pub fn converted(title: GameType, path: &str) -> Option<Self> {
        match classify(title, path, PreviewPolicy::Library) {
            PreviewKind::Texture(format)
                if format != image::ImageFormat::Png || is_swd_png(title, format) =>
            {
                Some(Self::Png)
            }
            PreviewKind::Text => Some(Self::Utf8),
            PreviewKind::Model(ModelFormat::Pal3(_) | ModelFormat::Dff) => Some(Self::Glb),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Export Original…",
            Self::Png => "Export as PNG…",
            Self::Utf8 => "Export as UTF-8 Text…",
            Self::Glb => "Export as GLB…",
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
    title: GameType,
    asset: &str,
    output: &Path,
    roots: &[PathBuf],
    format: ExportFormat,
) -> Result<()> {
    write_export(output, roots, ExistingFile::Keep, |temp| {
        match format {
            ExportFormat::Original => {
                let mut original = vfs.open(asset).with_context(|| format!("open {asset}"))?;
                io::copy(&mut original, temp).with_context(|| format!("export {asset}"))?;
            }
            ExportFormat::Png => {
                let source = texture_format(asset).context("unsupported source texture format")?;
                decode_texture(vfs, title, asset, source)?
                    .write_to(temp, image::ImageFormat::Png)
                    .with_context(|| format!("encode {asset} as PNG"))?;
            }
            ExportFormat::Utf8 => {
                ensure!(is_text(asset), "unsupported source text format");
                temp.write_all(read_text(vfs, asset)?.as_bytes())
                    .with_context(|| format!("encode {asset} as UTF-8"))?;
            }
            ExportFormat::Glb => {
                let glb = match classify(title, asset, PreviewPolicy::Library) {
                    PreviewKind::Model(ModelFormat::Pal3(format)) => format.export(vfs, asset),
                    PreviewKind::Model(ModelFormat::Dff) => {
                        let chunks = read_dff(vfs, asset)?;
                        shared::exporters::gltf::export_pal4_dff_to_glb(
                            &chunks,
                            vfs,
                            Path::new(asset),
                        )
                    }
                    _ => anyhow::bail!("unsupported GLB source model"),
                }
                .with_context(|| format!("convert {asset} to GLB"))?;
                temp.write_all(&glb).context("write GLB")?;
            }
        }
        Ok(())
    })
}

pub enum ExistingFile {
    Keep,
    Replace,
}

pub fn write_export(
    output: &Path,
    roots: &[PathBuf],
    existing: ExistingFile,
    write: impl FnOnce(&mut std::fs::File) -> Result<()>,
) -> Result<()> {
    let parent = output
        .parent()
        .context("export path has no parent")?
        .join(".")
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
    write(temp.as_file_mut())?;
    let target = parent.join(name);
    match existing {
        ExistingFile::Keep => temp.persist_noclobber(target).with_context(|| {
            format!(
                "save {} (existing files are not overwritten)",
                output.display()
            )
        })?,
        ExistingFile::Replace => temp
            .persist(target)
            .with_context(|| format!("save {}", output.display()))?,
    };
    Ok(())
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(any(target_os = "macos", windows)) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn replacing_export_keeps_old_file_until_write_succeeds() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("copy.glb");
        fs::write(&output, b"existing")?;
        let result = write_export(&output, &[], ExistingFile::Replace, |temp| {
            temp.write_all(b"partial")?;
            anyhow::bail!("conversion failed")
        });
        assert_eq!(result.unwrap_err().to_string(), "conversion failed");
        assert_eq!(fs::read(&output)?, b"existing");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        write_export(&output, &[], ExistingFile::Replace, |temp| {
            Ok(temp.write_all(b"replacement")?)
        })?;
        assert_eq!(fs::read(output)?, b"replacement");
        Ok(())
    }
}
