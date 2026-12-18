//! PAL5 terrain heightfields and grass placements.
//!
//! The inflated block starts at its first patch. Each patch has eight bounds
//! words, a 17×17 grid of heights, normals and baked colors, four terrain
//! texture IDs, and a count of grass placements. Each placement is a
//! `(terrain vertex index, atlas slice index)` pair; a nonempty list ends
//! with the grass `TextureID` from `G_textureConfig.ini`. The retail readers
//! at `0x77bc20` and `0x6d4510` use these independently of `.alp` weights.

use serde::Serialize;

pub const PATCH_EDGE: usize = 17;
const PATCH_VERTS: usize = PATCH_EDGE * PATCH_EDGE;
const HEIGHT_OFF: usize = 8;
const NORMAL_OFF: usize = HEIGHT_OFF + PATCH_VERTS;
const COLOR_OFF: usize = NORMAL_OFF + PATCH_VERTS * 3;
const PALETTE_OFF: usize = COLOR_OFF + PATCH_VERTS;
const COUNT_OFF: usize = PALETTE_OFF + 4;
const PAIRS_OFF: usize = COUNT_OFF + 1;
const GAMEBOX_MAGIC: u32 = 0x0001_e240;
const ZLIB_OFFSET: usize = 0x3c;

pub const PATCH_WORLD_SIZE: f32 = 320.0;
pub const CELL_WORLD_SIZE: f32 = PATCH_WORLD_SIZE / (PATCH_EDGE - 1) as f32;

#[derive(Debug, Clone, Serialize)]
pub struct MpVertexNormal {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MpGrassInstance {
    pub vertex: usize,
    pub slice: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct MpPatch {
    pub min_x: f32,
    pub min_z: f32,
    /// Retail grass-distance origin (the upper corner of the patch bounds).
    pub grass_anchor: [f32; 3],
    /// Row-major: rows along +Z and columns along +X.
    pub heights: Vec<f32>,
    pub normals: Vec<MpVertexNormal>,
    /// Baked `0xAARRGGBB` colors stored as `(f32)(i32)D3DCOLOR`.
    pub colors: Vec<u32>,
    pub tex_table: [i32; 4],
    pub grass_texture_id: Option<i32>,
    pub grass: Vec<MpGrassInstance>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MpFile {
    pub patches: Vec<MpPatch>,
    /// `(radians/sec, horizontal displacement)` from the standard v20 header.
    pub grass_wind: Option<[f32; 2]>,
    /// Compatibility fallback for patches without a palette. There is no
    /// separate footer in the retail stream; use the last patch's palette.
    pub texture_ids: [i32; 4],
}

#[derive(thiserror::Error, Debug)]
pub enum MpError {
    #[error("MP file too small")]
    TooSmall,
    #[error("bad MP magic: {0:#010x}")]
    BadMagic(u32),
    #[error("zlib stream not found")]
    NoZlib,
    #[error("decompression failed: {0}")]
    Inflate(String),
    #[error("invalid MP patch at payload byte {0}")]
    BadPatch(usize),
}

impl MpFile {
    pub fn read(raw: &[u8]) -> Result<Self, MpError> {
        if raw.len() < ZLIB_OFFSET + 2 {
            return Err(MpError::TooSmall);
        }
        let magic = u32::from_le_bytes(raw[..4].try_into().unwrap());
        if magic != GAMEBOX_MAGIC {
            return Err(MpError::BadMagic(magic));
        }
        let version = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        let header = u16::from_be_bytes([raw[ZLIB_OFFSET], raw[ZLIB_OFFSET + 1]]);
        let zpos = if raw[ZLIB_OFFSET] == 0x78 && header % 31 == 0 {
            ZLIB_OFFSET
        } else {
            raw.windows(2)
                .position(|w| w == [0x78, 0x9c])
                .ok_or(MpError::NoZlib)?
        };
        let body = miniz_oxide::inflate::decompress_to_vec_zlib(&raw[zpos..])
            .map_err(|e| MpError::Inflate(format!("{e:?}")))?;
        if version == 20 {
            let mut mp = Self::read_patches(&body)?;
            if zpos == ZLIB_OFFSET {
                let f = |off| f32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
                let wind = [f(0x30), f(0x34)];
                if wind.iter().all(|v| v.is_finite() && *v >= 0.0) {
                    mp.grass_wind = Some(wind);
                }
            }
            Ok(mp)
        } else {
            // Older containers may pad the patch stream. Retain signature
            // recovery for their terrain without assuming v20 grass semantics.
            let mut patches = Vec::new();
            let mut seen = std::collections::HashSet::new();
            let mut offset = 0;
            while offset + PAIRS_OFF * 4 <= body.len() {
                if let Some((mut patch, len)) = read_patch(&body[offset..]) {
                    if patch.min_x % PATCH_WORLD_SIZE == 0.0
                        && patch.min_z % PATCH_WORLD_SIZE == 0.0
                        && seen.insert((patch.min_x.to_bits(), patch.min_z.to_bits()))
                    {
                        patch.grass.clear();
                        patch.grass_texture_id = None;
                        patches.push(patch);
                        offset += len;
                        continue;
                    }
                }
                offset += 4;
            }
            Self::from_patches(patches)
        }
    }

    fn read_patches(body: &[u8]) -> Result<Self, MpError> {
        let mut patches = Vec::new();
        let mut offset = 0;
        while offset < body.len() {
            let (patch, len) = read_patch(&body[offset..]).ok_or(MpError::BadPatch(offset))?;
            patches.push(patch);
            offset += len;
        }
        Self::from_patches(patches)
    }

    fn from_patches(patches: Vec<MpPatch>) -> Result<Self, MpError> {
        let texture_ids = patches.last().ok_or(MpError::BadPatch(0))?.tex_table;
        Ok(Self {
            patches,
            grass_wind: None,
            texture_ids,
        })
    }
}

fn read_patch(bytes: &[u8]) -> Option<(MpPatch, usize)> {
    let head = bytes.get(..PAIRS_OFF * 4)?;
    let word =
        |data: &[u8], i: usize| u32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap());
    let f = |i| f32::from_bits(word(head, i));
    let count = usize::try_from(word(head, COUNT_OFF)).ok()?;
    let end = PAIRS_OFF.checked_add(count.checked_mul(2)?)?;
    let len = end.checked_add(usize::from(count > 0))?.checked_mul(4)?;
    let record = bytes.get(..len)?;
    let (min_x, min_z) = (f(3), f(5));
    if !((f(0) - min_x - PATCH_WORLD_SIZE).abs() <= 0.5
        && (f(2) - min_z - PATCH_WORLD_SIZE).abs() <= 0.5)
    {
        return None;
    }

    let grass = (0..count)
        .filter_map(|i| {
            let vertex = word(record, PAIRS_OFF + i * 2) as usize;
            let slice = word(record, PAIRS_OFF + i * 2 + 1) as i32;
            (vertex < PATCH_VERTS && slice >= 0).then_some(MpGrassInstance {
                vertex,
                slice: slice as usize,
            })
        })
        .collect();
    let patch = MpPatch {
        min_x,
        min_z,
        grass_anchor: [f(0), f(1), f(2)],
        heights: (0..PATCH_VERTS).map(|v| f(HEIGHT_OFF + v)).collect(),
        normals: (0..PATCH_VERTS)
            .map(|v| {
                let i = NORMAL_OFF + v * 3;
                MpVertexNormal {
                    x: f(i),
                    y: f(i + 1),
                    z: f(i + 2),
                }
            })
            .collect(),
        colors: (0..PATCH_VERTS)
            .map(|v| {
                let color = f(COLOR_OFF + v);
                if color.is_finite() {
                    color as i32 as u32
                } else {
                    u32::MAX
                }
            })
            .collect(),
        tex_table: std::array::from_fn(|i| word(head, PALETTE_OFF + i) as i32),
        grass_texture_id: (count > 0).then(|| word(record, end) as i32),
        grass,
    };
    Some((patch, len))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(min_x: f32, grass: &[(u32, u32)], texture: u32) -> Vec<u8> {
        let mut words = vec![0; PAIRS_OFF];
        words[0] = (min_x + PATCH_WORLD_SIZE).to_bits();
        words[1] = 100.0f32.to_bits();
        words[2] = PATCH_WORLD_SIZE.to_bits();
        words[3] = min_x.to_bits();
        words[HEIGHT_OFF + 7] = 45.0f32.to_bits();
        words[NORMAL_OFF + 1] = 1.0f32.to_bits();
        words[COLOR_OFF] = (-1.0f32).to_bits();
        words[PALETTE_OFF..COUNT_OFF].copy_from_slice(&[5, 10, 1, u32::MAX]);
        words[COUNT_OFF] = grass.len() as u32;
        if !grass.is_empty() {
            words.extend(grass.iter().flat_map(|&(vertex, slice)| [vertex, slice]));
            words.push(texture);
        }
        words.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    fn wrap(body: &[u8], version: u32) -> Vec<u8> {
        let mut raw = vec![0; ZLIB_OFFSET];
        raw[..4].copy_from_slice(&GAMEBOX_MAGIC.to_le_bytes());
        raw[4..8].copy_from_slice(&version.to_le_bytes());
        raw.extend(miniz_oxide::deflate::compress_to_vec_zlib(body, 6));
        raw
    }

    #[test]
    fn walks_variable_grass_tails_without_skipping_first_or_last_patch() {
        let mut body = patch(0.0, &[(7, 6), (7, 2), (289, 0)], 52);
        body.extend(patch(320.0, &[], 0));
        let mut raw = wrap(&body, 20);
        raw[0x30..0x34].copy_from_slice(&0.7f32.to_le_bytes());
        raw[0x34..0x38].copy_from_slice(&2.0f32.to_le_bytes());
        let mp = MpFile::read(&raw).unwrap();
        assert_eq!(mp.grass_wind, Some([0.7, 2.0]));
        assert_eq!(mp.patches.len(), 2);
        let first = &mp.patches[0];
        assert_eq!(first.min_x, 0.0);
        assert_eq!(first.grass_anchor, [320.0, 100.0, 320.0]);
        assert_eq!(first.heights[7], 45.0);
        assert_eq!(first.normals[0].y, 1.0);
        assert_eq!(first.colors[0], u32::MAX);
        assert_eq!(first.tex_table, [5, 10, 1, -1]);
        assert_eq!(first.grass_texture_id, Some(52));
        assert_eq!(
            first.grass,
            [
                MpGrassInstance {
                    vertex: 7,
                    slice: 6
                },
                MpGrassInstance {
                    vertex: 7,
                    slice: 2
                },
            ]
        );
        assert_eq!(mp.patches[1].min_x, 320.0);
        assert_eq!(mp.patches[1].grass_texture_id, None);
        assert!(mp.patches[1].grass.is_empty());
    }

    #[test]
    fn recovers_terrain_in_padded_older_stream_without_enabling_grass() {
        let mut body = vec![0; 32];
        body.extend(patch(320.0, &[(7, 6)], 52));
        body.extend([0; 16]);
        let mp = MpFile::read(&wrap(&body, 19)).unwrap();
        assert_eq!(mp.grass_wind, None);
        assert_eq!(mp.patches.len(), 1);
        assert_eq!(mp.patches[0].min_x, 320.0);
        assert_eq!(mp.patches[0].heights[7], 45.0);
        assert!(mp.patches[0].grass.is_empty());
        assert_eq!(mp.patches[0].grass_texture_id, None);
    }

    #[test]
    fn rejects_truncated_grass_tail() {
        let mut body = patch(0.0, &[(7, 6)], 52);
        body.truncate(body.len() - 4);
        assert!(matches!(
            MpFile::read_patches(&body),
            Err(MpError::BadPatch(0))
        ));
    }

    #[test]
    fn rejects_bad_magic() {
        let mut file = vec![0u8; 0x40];
        file[0..4].copy_from_slice(&0xdead_beefu32.to_le_bytes());
        assert!(matches!(MpFile::read(&file), Err(MpError::BadMagic(_))));
    }
}
