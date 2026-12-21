use std::{
    cell::RefCell,
    collections::HashMap,
    io::{self, Read},
};

use crosscom::ComRc;
use mini_fs::{MiniFs, StoreExt};
use radiance_scripting::{comdef::services::ISprite, services::sprite::SpriteUploader};

use super::canvas::Canvas;

const HEADER: [u8; 20] = *b"TNFT\x01\0\0\0\x10\0\0\0\x01\0\0\0\0\0\x01\0";
const GLYPH_BYTES: usize = 32;
const FILE_BYTES: usize = HEADER.len() + 65536 * GLYPH_BYTES;
const CELL: usize = 18;
const PAGE: usize = 16 * CELL;

pub struct SaveFont {
    glyphs: Box<[u8]>,
    uploader: SpriteUploader,
    pages: RefCell<HashMap<usize, ComRc<ISprite>>>,
}

impl SaveFont {
    pub fn load(vfs: &MiniFs, uploader: SpriteUploader) -> io::Result<Self> {
        let mut bytes = Vec::new();
        vfs.open("/basedata/basedata/gbdata/unicode16.tft")?
            .take(FILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        let glyphs = decode(&bytes)?.into();
        Ok(Self {
            glyphs,
            uploader,
            pages: RefCell::default(),
        })
    }

    fn glyph(&self, code: usize) -> &[u8] {
        &self.glyphs[code * GLYPH_BYTES..][..GLYPH_BYTES]
    }

    fn page(&self, index: usize) -> ComRc<ISprite> {
        self.pages
            .borrow_mut()
            .entry(index)
            .or_insert_with(|| {
                let mut rgba = vec![255; PAGE * PAGE * 4];
                for (i, pixel) in rgba.chunks_exact_mut(4).enumerate() {
                    let (x, y) = (i % PAGE, i / PAGE);
                    let (xx, yy) = (x % CELL, y % CELL);
                    let code = index * 256 + y / CELL * 16 + x / CELL;
                    pixel[3] = if (1..=16).contains(&xx) && (1..=16).contains(&yy) {
                        coverage(self.glyph(code), xx - 1, yy - 1)
                    } else {
                        0
                    };
                }
                self.uploader
                    .upload(rgba, PAGE as u32, PAGE as u32)
                    .expect("fixed-size save font page")
            })
            .clone()
    }

    pub(super) fn paint(&self, c: &Canvas, mut x: f64, y: f64, color: [f64; 4], text: &str) {
        for ch in text.chars() {
            let code = ch as usize;
            let ascii = (' '..='~').contains(&ch);
            let width = if ascii { 8. } else { 16. };
            if !ch.is_whitespace() {
                if code > u16::MAX as usize || self.glyph(code).iter().all(|&b| b == 0) {
                    c.text(x, y, 16., color, ch.encode_utf8(&mut [0; 4]));
                } else {
                    let page = self.page(code / 256);
                    // The native renderer crops printable ASCII to the middle half of its cell.
                    let u = (code % 16 * CELL + 1 + if ascii { 4 } else { 0 }) as f64;
                    let v = (code / 16 % 16 * CELL + 1) as f64;
                    c.sprite_uv_tinted(
                        &page,
                        [x, y, x + width, y + 16.],
                        [u, v, u + width, v + 16.].map(|n| n / PAGE as f64),
                        color,
                    );
                }
            }
            x += width;
        }
    }
}

fn decode(bytes: &[u8]) -> io::Result<&[u8]> {
    if bytes.len() != FILE_BYTES || !bytes.starts_with(&HEADER) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid unicode16.tft",
        ));
    }
    Ok(&bytes[HEADER.len()..])
}

fn coverage(glyph: &[u8], x: usize, y: usize) -> u8 {
    255 * ((glyph[y * 2 + x / 8] >> (x % 8)) & 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::store_ext::StoreExt2;

    #[test]
    fn save_font_decodes_lsb_first_unicode_cells_and_rejects_truncation() {
        let mut bytes = vec![0; FILE_BYTES];
        bytes[..HEADER.len()].copy_from_slice(&HEADER);
        let index = '金' as usize * GLYPH_BYTES;
        bytes[HEADER.len() + index + 3] = 0x80;
        let glyph = &decode(&bytes).unwrap()[index..][..GLYPH_BYTES];
        assert_eq!(coverage(glyph, 15, 1), 255);
        assert_eq!(coverage(glyph, 8, 1), 0);
        assert_eq!(coverage(glyph, 15, 0), 0);
        assert!(decode(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn save_font_and_browser_sounds_are_shipped_by_both_games() {
        for key in ["PAL3_ASSET_PATH", "PAL3A_ASSET_PATH"] {
            let vfs = packfs::init_virtual_fs(std::env::var_os(key).expect(key), None);
            let bytes = vfs
                .read_to_end("/basedata/basedata/gbdata/unicode16.tft")
                .unwrap();
            let glyphs = decode(&bytes).unwrap();
            for ch in ['0', '9', '金', '钱'] {
                let i = ch as usize * GLYPH_BYTES;
                assert!(
                    glyphs[i..i + GLYPH_BYTES].iter().any(|&b| b != 0),
                    "{key}: {ch}"
                );
            }
            for cue in super::super::SaveBrowserSound::ALL {
                let wav = vfs
                    .read_to_end(format!("/snd/{}.wav", cue.asset()))
                    .unwrap();
                assert_eq!(&wav[..4], b"RIFF");
                assert_eq!(&wav[8..12], b"WAVE");
            }
        }
    }
}
