use std::{
    cell::RefCell,
    collections::HashMap,
    io::{self, Read},
};

use crosscom::ComRc;
use mini_fs::{MiniFs, StoreExt};
use radiance::{
    comdef::IUiHost,
    ui::{UiRect, UiSprite, UiSurface},
};
use radiance_scripting::{comdef::services::ISprite, services::sprite::SpriteUploader};

use super::canvas::Canvas;

const HEADER: [u8; 20] = *b"TNFT\x01\0\0\0\x10\0\0\0\x01\0\0\0\0\0\x01\0";
const GLYPH_BYTES: usize = 32;
const FILE_BYTES: usize = HEADER.len() + 65536 * GLYPH_BYTES;
const CELL: usize = 18;
const PAGE: usize = 16 * CELL;
pub(super) const NATIVE_SIZE: f32 = 16.;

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

    pub(super) fn paint(&self, c: &Canvas, x: f64, y: f64, color: [f64; 4], text: &str) {
        self.draw_line(
            x,
            y,
            f64::from(NATIVE_SIZE),
            text,
            |page, rect, uv| c.sprite_uv_tinted(page, rect, uv, color),
            |x, y, ch| {
                c.text(
                    x,
                    y,
                    f64::from(NATIVE_SIZE),
                    color,
                    ch.encode_utf8(&mut [0; 4]),
                )
            },
        );
    }

    fn draw_line(
        &self,
        mut x: f64,
        y: f64,
        size: f64,
        text: &str,
        mut draw: impl FnMut(&ComRc<ISprite>, [f64; 4], [f64; 4]),
        mut missing: impl FnMut(f64, f64, char),
    ) {
        for ch in text.chars() {
            let code = ch as usize;
            let advance = glyph_advance(ch);
            let width = size * f64::from(advance);
            if !ch.is_whitespace() {
                if code > u16::MAX as usize || self.glyph(code).iter().all(|&b| b == 0) {
                    missing(x, y, ch);
                } else {
                    let page = self.page(code / 256);
                    // The native renderer crops printable ASCII to the middle half of its cell.
                    let u = (code % 16 * CELL + 1 + if advance == 0.5 { 4 } else { 0 }) as f64;
                    let v = (code / 16 % 16 * CELL + 1) as f64;
                    draw(
                        &page,
                        [x, y, x + width, y + size],
                        [
                            u,
                            v,
                            u + f64::from(NATIVE_SIZE * advance),
                            v + f64::from(NATIVE_SIZE),
                        ]
                        .map(|n| n / PAGE as f64),
                    );
                }
            }
            x += width;
        }
    }
}

fn glyph_advance(ch: char) -> f32 {
    if (' '..='~').contains(&ch) { 0.5 } else { 1. }
}

pub(super) fn bitmap_text_width(size: f32, text: &str) -> f32 {
    text.lines()
        .map(|line| line.chars().map(glyph_advance).sum::<f32>() * size)
        .fold(0., f32::max)
}

pub(super) fn bitmap_lines(text: &str, size: f32, wrap_width: f32, mut emit: impl FnMut(&str)) {
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut start = 0;
        let mut width = 0.;
        if wrap_width > 0. {
            for (end, ch) in line.char_indices() {
                let advance = glyph_advance(ch) * size;
                if end > start && width + advance > wrap_width {
                    emit(&line[start..end]);
                    start = end;
                    width = 0.;
                }
                width += advance;
            }
        }
        emit(&line[start..]);
    }
}

pub(super) struct BitmapTextSurface<'a> {
    pub host: &'a ComRc<IUiHost>,
    pub font: &'a SaveFont,
}

impl UiSurface for BitmapTextSurface<'_> {
    fn dpi_scale(&self) -> f32 {
        UiSurface::dpi_scale(self.host)
    }

    fn delta_time(&self) -> f32 {
        UiSurface::delta_time(self.host)
    }

    fn elapsed_time(&self) -> f32 {
        self.host.elapsed_time()
    }

    fn draw_sprite(&self, sprite: UiSprite, rect: UiRect) {
        self.host.draw_sprite(sprite, rect);
    }

    fn draw_texture(&self, id: i32, rect: UiRect) {
        self.host.draw_texture(id, rect);
    }

    fn clip_rect(&self, rect: UiRect, body: &mut dyn FnMut()) {
        UiSurface::clip_rect(self.host, rect, body);
    }

    fn text_width(&self, size: f32, text: &str) -> f32 {
        bitmap_text_width(size, text)
    }

    fn text_height(&self, size: f32, wrap_width: f32, text: &str) -> f32 {
        let mut lines = 0;
        bitmap_lines(text, size, wrap_width, |_| lines += 1);
        lines as f32 * size
    }

    fn draw_text(
        &self,
        x: f32,
        mut y: f32,
        size: f32,
        wrap_width: f32,
        color: [f32; 4],
        text: &str,
    ) {
        let [r, g, b, a] = color;
        bitmap_lines(text, size, wrap_width, |line| {
            self.font.draw_line(
                f64::from(x),
                f64::from(y),
                f64::from(size),
                line,
                |page, rect, uv| {
                    let [x0, y0, x1, y1] = rect.map(|v| v as f32);
                    let [u0, v0, u1, v1] = uv.map(|v| v as f32);
                    self.host.image_rect_tinted(
                        page.com_id(),
                        x0,
                        y0,
                        x1,
                        y1,
                        u0,
                        v0,
                        u1,
                        v1,
                        r,
                        g,
                        b,
                        a,
                    );
                },
                |x, y, ch| {
                    self.host.draw_text(
                        x as f32,
                        y as f32,
                        size,
                        0.,
                        color,
                        ch.encode_utf8(&mut [0; 4]),
                    )
                },
            );
            y += size;
        });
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
    fn bitmap_wrap_uses_native_half_and_full_cell_advances() {
        let mut lines = Vec::new();
        bitmap_lines("金90钱\n\n钱", NATIVE_SIZE, 32., |line| {
            lines.push(line.to_owned())
        });
        assert_eq!(lines, ["金90", "钱", "", "钱"]);
    }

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
