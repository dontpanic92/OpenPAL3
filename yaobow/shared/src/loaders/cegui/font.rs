use std::collections::HashMap;

use anyhow::{Result, anyhow};
use common::store_ext::StoreExt2;
use mini_fs::MiniFs;

use super::imageset::{self, Imageset};

pub(crate) struct BitmapFont {
    pub name: String,
    pub imageset_path: String,
    pub glyphs: HashMap<u32, String>,
}

impl BitmapFont {
    pub fn parse(bytes: &[u8]) -> Result<Option<Self>> {
        let text = String::from_utf8_lossy(bytes);
        let document = roxmltree::Document::parse(&text)?;
        let root = document.root_element();
        if root.tag_name().name() != "Font" {
            return Err(anyhow!("expected <Font>"));
        }
        if root.attribute("Type") != Some("Static") {
            return Ok(None);
        }
        let name = root
            .attribute("Name")
            .ok_or_else(|| anyhow!("missing font Name"))?;
        let filename = root
            .attribute("Filename")
            .ok_or_else(|| anyhow!("missing font Filename"))?;
        let mut glyphs = HashMap::new();
        for mapping in root.children().filter(|node| node.has_tag_name("Mapping")) {
            let codepoint = mapping
                .attribute("Codepoint")
                .ok_or_else(|| anyhow!("missing Codepoint"))?
                .parse()?;
            let image = mapping
                .attribute("Image")
                .ok_or_else(|| anyhow!("missing glyph Image"))?;
            glyphs.insert(codepoint, image.to_lowercase());
        }
        Ok(Some(Self {
            name: name.to_owned(),
            imageset_path: imageset::normalise_vfs_path(filename),
            glyphs,
        }))
    }

    pub fn load_atlas(&self, vfs: &MiniFs, font_path: &str) -> Result<(Imageset, Vec<u8>)> {
        if vfs.read_to_end(&self.imageset_path).is_ok() {
            return imageset::load_imageset_with_atlas(vfs, &self.imageset_path);
        }
        let directory = std::path::Path::new(font_path)
            .parent()
            .unwrap_or(std::path::Path::new("/"));
        let basename = std::path::Path::new(&self.imageset_path)
            .file_name()
            .ok_or_else(|| anyhow!("missing imageset basename"))?;
        imageset::load_imageset_with_atlas(vfs, &directory.join(basename).to_string_lossy())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;

    #[test]
    fn static_font_preserves_zero_mapping_and_independent_atlas_filename() {
        let font = BitmapFont::parse(br#"<Font Name="Level_font" Filename="gamedata\ui\fonts\level_font_0.imageset" Type="Static">
            <Mapping Codepoint="48" Image="10"/><Mapping Codepoint="49" Image="1"/>
            </Font>"#).unwrap().unwrap();
        assert_eq!(font.name, "Level_font");
        assert_eq!(
            font.imageset_path,
            "/gamedata/ui/fonts/level_font_0.imageset"
        );
        assert_eq!(font.glyphs.get(&48).unwrap(), "10");
        assert_eq!(font.glyphs.get(&49).unwrap(), "1");
        assert!(!font.glyphs.contains_key(&50));
    }

    #[test]
    fn dynamic_fonts_are_not_bitmap_fonts_and_invalid_mappings_fail() {
        assert!(
            BitmapFont::parse(br#"<Font Name="SimSun" Type="Dynamic"/>"#)
                .unwrap()
                .is_none()
        );
        assert!(BitmapFont::parse(br#"<Font Name="bad" Type="Static" Filename="x.imageset"><Mapping Codepoint="x" Image="1"/></Font>"#).is_err());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_level_font_resolves_differently_named_atlas_and_all_ten_digits() {
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let path = "/gamedata/ui/fonts/level_font.font";
        let font = BitmapFont::parse(&vfs.read_to_end(path).unwrap())
            .unwrap()
            .unwrap();
        let (imageset, bytes) = font.load_atlas(&vfs, path).unwrap();
        assert_eq!(imageset.name, "zi20");
        let atlas = image::load_from_memory(&bytes).unwrap();
        for digit in 0..10 {
            let glyph = &imageset.images[&font.glyphs[&(48 + digit)]];
            assert_eq!((glyph.width, glyph.height), (15, 12));
            assert_eq!(glyph.x, if digit == 0 { 135 } else { (9 - digit) * 15 });
            assert!(glyph.x + glyph.width <= atlas.width());
            assert!(glyph.y + glyph.height <= atlas.height());
        }
    }
}
