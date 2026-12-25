//! PAL5/PAL5Q `servermap.bpd` navigation grid.
//!
//! The retail stream loaders (PAL5 `0x739d40`, PAL5Q `0x73b790`) read
//! `(layout, codec_version, decoded_size_including_header)` as three LE u32s,
//! undo four byte XORs, then decompress the rest of the file. The decoded
//! body begins with `(width: u32, height: u32, scale: f32, field_0c: u32)`.
//! Retail copies only the grid that follows. Installed files also have a
//! count and 88-byte records after the grid, which these loaders ignore.

use byteorder::{ByteOrder, LittleEndian};

const HEADER_SIZE: usize = 12;
const GRID_HEADER_SIZE: usize = 16;
const BYTE_GRID: u32 = 0x1e241;
const PACKED_GRID: u32 = 0x1e240;
const XOR_BYTES: [(usize, u8); 4] = [(0x16, 0x64), (0x18, 0x64), (0x1a, 0x6b), (0x1c, 0x64)];
// Bound allocations from the file header, including LZO's output buffer.
const MAX_DECODED_SIZE: usize = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ServerMapError {
    #[error("truncated server map file")]
    TruncatedFile,
    #[error("unknown server map grid layout {0:#x}")]
    BadLayout(u32),
    #[error("invalid server map decoded size {0}")]
    InvalidDecodedSize(usize),
    #[error("server map decompression failed: {0}")]
    Decompression(String),
    #[error("server map decoded length does not match its header")]
    DecodedLengthMismatch,
    #[error("invalid or truncated server map grid ({0} x {1})")]
    InvalidGrid(u32, u32),
}

#[derive(Debug)]
pub enum ServerMapGrid {
    /// One byte of flags per cell, in row-major X/Z order.
    CellFlags(Vec<u8>),
    /// Legacy packed bitmap. Kept raw because its cell semantics are unverified.
    PackedBitmap(Vec<u8>),
}

#[derive(Debug)]
pub struct ServerMapFile {
    pub codec_version: u32,
    pub width: u32,
    pub height: u32,
    /// Stored scale; the retail pathfinder independently uses 10 world units per cell.
    pub scale: f32,
    pub field_0c: u32,
    pub grid: ServerMapGrid,
}

impl ServerMapFile {
    pub fn read(raw: &[u8]) -> Result<Self, ServerMapError> {
        if raw.len() <= XOR_BYTES[3].0 {
            return Err(ServerMapError::TruncatedFile);
        }
        let layout = LittleEndian::read_u32(raw);
        if !matches!(layout, BYTE_GRID | PACKED_GRID) {
            return Err(ServerMapError::BadLayout(layout));
        }
        let codec_version = LittleEndian::read_u32(&raw[4..]);
        let decoded_size = LittleEndian::read_u32(&raw[8..]) as usize;
        if !(HEADER_SIZE + GRID_HEADER_SIZE..=MAX_DECODED_SIZE).contains(&decoded_size) {
            return Err(ServerMapError::InvalidDecodedSize(decoded_size));
        }
        let body_len = decoded_size - HEADER_SIZE;

        let mut packed = raw[HEADER_SIZE..].to_vec();
        for (offset, mask) in XOR_BYTES {
            packed[offset - HEADER_SIZE] ^= mask;
        }
        let mut body = if codec_version < 2 {
            let mut body = vec![0; body_len];
            let written = lzokay::decompress::decompress(&packed, &mut body)
                .map_err(|error| ServerMapError::Decompression(error.to_string()))?;
            body.truncate(written);
            body
        } else {
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&packed, body_len)
                .map_err(|error| ServerMapError::Decompression(error.to_string()))?
        };
        if body.len() != body_len {
            return Err(ServerMapError::DecodedLengthMismatch);
        }

        let width = LittleEndian::read_u32(&body);
        let height = LittleEndian::read_u32(&body[4..]);
        let scale = LittleEndian::read_f32(&body[8..]);
        let field_0c = LittleEndian::read_u32(&body[12..]);
        let cells = (width as usize)
            .checked_mul(height as usize)
            .filter(|&cells| cells != 0)
            .ok_or(ServerMapError::InvalidGrid(width, height))?;
        let grid_len = if layout == PACKED_GRID {
            cells / 8
        } else {
            cells
        };
        if grid_len == 0 || grid_len > body.len() - GRID_HEADER_SIZE {
            return Err(ServerMapError::InvalidGrid(width, height));
        }
        body.truncate(GRID_HEADER_SIZE + grid_len);
        body.drain(..GRID_HEADER_SIZE);
        let grid = if layout == PACKED_GRID {
            ServerMapGrid::PackedBitmap(body)
        } else {
            ServerMapGrid::CellFlags(body)
        };

        Ok(Self {
            codec_version,
            width,
            height,
            scale,
            field_0c,
            grid,
        })
    }

    /// Raw flags for an in-bounds cell in the byte grid.
    pub fn cell_flags(&self, x: u32, z: u32) -> Option<u8> {
        if x >= self.width || z >= self.height {
            return None;
        }
        let ServerMapGrid::CellFlags(flags) = &self.grid else {
            return None;
        };
        let index = (z as usize)
            .checked_mul(self.width as usize)?
            .checked_add(x as usize)?;
        flags.get(index).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(grid: &[u8]) -> Vec<u8> {
        let mut body = [4u32, 2, 20f32.to_bits(), 2].map(u32::to_le_bytes).concat();
        body.extend_from_slice(grid);
        body.extend_from_slice(&1u32.to_le_bytes());
        body.extend_from_slice(&[0xa5; 88]);
        body
    }

    fn file(layout: u32, version: u32, body: &[u8]) -> Vec<u8> {
        let packed = if version < 2 {
            minilzo_rs::LZO::init().unwrap().compress(body).unwrap()
        } else {
            miniz_oxide::deflate::compress_to_vec_zlib(body, 6)
        };
        let mut raw = [layout, version, (HEADER_SIZE + body.len()) as u32]
            .map(u32::to_le_bytes)
            .concat();
        raw.extend_from_slice(&packed);
        for (offset, mask) in [(22, 100), (24, 100), (26, 107), (28, 100)] {
            raw[offset] ^= mask;
        }
        raw
    }

    #[test]
    fn decodes_both_retail_codecs_and_excludes_the_trailer() {
        let cells = [0, 0x20, 0x80, 3, 4, 0xff, 6, 7];
        for version in [1, 2] {
            let map = ServerMapFile::read(&file(BYTE_GRID, version, &body(&cells))).unwrap();
            assert_eq!((map.width, map.height, map.scale), (4, 2, 20.0));
            assert_eq!(map.cell_flags(1, 1), Some(0xff));
            assert_eq!(map.cell_flags(4, 0), None);
            assert_eq!(map.cell_flags(0, 2), None);
            assert!(matches!(map.grid, ServerMapGrid::CellFlags(flags) if flags == cells));
        }
    }

    #[test]
    fn preserves_the_legacy_packed_bitmap() {
        let map = ServerMapFile::read(&file(PACKED_GRID, 1, &body(&[0xb3]))).unwrap();
        assert_eq!(map.cell_flags(0, 0), None);
        assert!(matches!(map.grid, ServerMapGrid::PackedBitmap(bits) if bits == [0xb3]));
    }

    #[test]
    fn rejects_short_decoded_data_and_truncated_cells() {
        for version in [1, 2] {
            let mut raw = file(BYTE_GRID, version, &body(&[0; 8]));
            raw[8] += 1;
            assert!(matches!(
                ServerMapFile::read(&raw),
                Err(ServerMapError::DecodedLengthMismatch)
            ));
        }
        let mut decoded = body(&[0; 8]);
        decoded[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            ServerMapFile::read(&file(BYTE_GRID, 2, &decoded)),
            Err(ServerMapError::InvalidGrid(..))
        ));
    }
}
