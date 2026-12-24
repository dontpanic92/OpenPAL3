use std::io::{Cursor, Read};

use anyhow::{Context, ensure};
use byteorder::{LittleEndian, ReadBytesExt};
use common::read_ext::ReadExt;
use serde::Serialize;

use crate::rwbs::{
    ChunkHeader, ChunkType, FormatFlag, Normal, PrelitColor, TexCoord, Triangle, Vec3f, check_ty,
    extension::Extension,
};

#[derive(Debug, Serialize)]
pub enum Sector {
    PlaneSector(PlaneSector),
    AtomicSector(AtomicSector),
}

#[derive(Debug, Serialize)]
pub struct PlaneSector {
    /// Byte offset of the split axis in a RenderWare vector: 0, 4, or 8.
    pub sector_type: u32,
    pub value: f32,
    pub left_child_type: u32,
    pub right_child_type: u32,
    pub left_value: f32,
    pub right_value: f32,
    pub left_child: Box<Sector>,
    pub right_child: Box<Sector>,
}

impl PlaneSector {
    pub fn read_header(cursor: &mut dyn Read) -> anyhow::Result<ChunkHeader> {
        let header = ChunkHeader::read(cursor)?;
        check_ty!(header.ty, ChunkType::PLANE_SECTOR);

        Ok(header)
    }

    pub fn read(cursor: &mut dyn Read, flag: FormatFlag) -> anyhow::Result<Self> {
        let header = ChunkHeader::read(cursor)?;
        check_ty!(header.ty, ChunkType::STRUCT);
        let overlap = flag.contains(FormatFlag::SECTORS_OVERLAP);
        anyhow::ensure!(
            header.length == 24 || (!overlap && header.length == 16),
            "invalid BSP plane sector struct length {}",
            header.length
        );

        let sector_type = cursor.read_u32_le()?;
        let value = cursor.read_f32::<LittleEndian>()?;
        let left_child_type = cursor.read_u32_le()?;
        let right_child_type = cursor.read_u32_le()?;
        let (left_value, right_value) = if header.length == 24 {
            let left = cursor.read_f32::<LittleEndian>()?;
            let right = cursor.read_f32::<LittleEndian>()?;
            if overlap {
                (left, right)
            } else {
                (value, value)
            }
        } else {
            (value, value)
        };

        let left_child = if left_child_type != 0 {
            let _ = AtomicSector::read_header(cursor)?;
            let sector = AtomicSector::read(cursor, flag)?;
            Box::new(Sector::AtomicSector(sector))
        } else {
            let _ = PlaneSector::read_header(cursor)?;
            let plane = PlaneSector::read(cursor, flag)?;
            Box::new(Sector::PlaneSector(plane))
        };

        let right_child = if right_child_type != 0 {
            let _ = AtomicSector::read_header(cursor)?;
            let sector = AtomicSector::read(cursor, flag)?;
            Box::new(Sector::AtomicSector(sector))
        } else {
            let _ = PlaneSector::read_header(cursor)?;
            let plane = PlaneSector::read(cursor, flag)?;
            Box::new(Sector::PlaneSector(plane))
        };

        Ok(Self {
            sector_type,
            value,
            left_child_type,
            right_child_type,
            left_value,
            right_value,
            left_child,
            right_child,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(ty: ChunkType, body: &[u8]) -> Vec<u8> {
        [
            ty.0.to_le_bytes().as_slice(),
            (body.len() as u32).to_le_bytes().as_slice(),
            &0u32.to_le_bytes(),
            body,
        ]
        .concat()
    }

    #[test]
    fn plane_sector_reads_axis_and_effective_overlap_bounds() {
        let leaf = chunk(
            ChunkType::ATOMIC_SECTOR,
            &[
                chunk(ChunkType::STRUCT, &[0; 44]),
                chunk(ChunkType::EXTENSION, &[]),
            ]
            .concat(),
        );
        let values = [
            8,
            3.0f32.to_bits(),
            1,
            1,
            4.0f32.to_bits(),
            2.0f32.to_bits(),
        ];
        for (flag, size, bounds) in [
            (FormatFlag::SECTORS_OVERLAP, 6, (4.0, 2.0)),
            (FormatFlag(0), 6, (3.0, 3.0)),
            (FormatFlag(0), 4, (3.0, 3.0)),
        ] {
            let body: Vec<_> = values[..size]
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect();
            let stream = [chunk(ChunkType::STRUCT, &body), leaf.clone(), leaf.clone()].concat();
            let mut cursor = stream.as_slice();
            let plane = PlaneSector::read(&mut cursor, flag).unwrap();
            assert_eq!(plane.sector_type, 8);
            assert_eq!(plane.value, 3.0);
            assert_eq!((plane.left_value, plane.right_value), bounds);
            assert!(cursor.is_empty());
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AtomicSector {
    pub bbox_min: Vec3f,
    pub bbox_max: Vec3f,
    pub vertices: Vec<Vec3f>,
    pub prelit_colors: Option<Vec<PrelitColor>>,
    pub normals: Option<Vec<Normal>>,
    pub texcoords: Option<Vec<TexCoord>>,
    pub texcoords2: Option<Vec<TexCoord>>,
    pub triangles: Vec<Triangle>,
    pub extensions: Vec<Extension>,
}

impl AtomicSector {
    /// Triangle references from the modern RenderWare collision plugin.
    /// A sector without the plugin does not take part in world line queries.
    pub fn collision_triangles(&self) -> anyhow::Result<Option<Vec<[u16; 3]>>> {
        let Some(plugin) = self
            .extensions
            .iter()
            .find_map(|extension| match extension {
                Extension::UnknownPlugin(plugin) if plugin.ty.0 == 0x11d => Some(plugin),
                _ => None,
            })
        else {
            return Ok(None);
        };
        let bytes = plugin.data.as_slice();
        let mut reader = Cursor::new(bytes);
        ensure!(
            reader.read_u32_le()? >= 0x36001,
            "unsupported legacy BSP collision tree"
        );
        let tree = ChunkHeader::read(&mut reader)?;
        let data = ChunkHeader::read(&mut reader)?;
        ensure!(
            tree.ty.0 == 0x2c
                && (tree.length as usize).checked_add(16) == Some(bytes.len())
                && data.ty == ChunkType::STRUCT
                && data.length.checked_add(12) == Some(tree.length),
            "invalid BSP collision tree chunks"
        );
        let flags = reader.read_u32_le()?;
        reader.set_position(reader.position() + 24); // tree bounds
        let entries = reader.read_u32_le()? as usize;
        let branches = reader.read_u32_le()? as usize;
        let remap = flags & 1 != 0;
        ensure!(
            entries <= self.triangles.len(),
            "too many BSP collision entries"
        );
        let start = branches
            .checked_mul(16)
            .and_then(|len| (reader.position() as usize).checked_add(len))
            .context("oversized BSP collision branches")?;
        let remap_len = if remap {
            entries
                .checked_mul(2)
                .context("oversized BSP collision remap")?
        } else {
            0
        };
        ensure!(
            bytes.len().checked_sub(start) == Some(remap_len),
            "invalid BSP collision tree size"
        );
        reader.set_position(start as u64);
        let triangles = (0..entries)
            .map(|entry| {
                let index = if remap {
                    usize::from(reader.read_u16_le()?)
                } else {
                    entry
                };
                self.triangles
                    .get(index)
                    .map(|triangle| triangle.index)
                    .context("invalid BSP collision triangle")
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Some(triangles))
    }

    pub fn read_header(cursor: &mut dyn Read) -> anyhow::Result<ChunkHeader> {
        let header = ChunkHeader::read(cursor)?;
        check_ty!(header.ty, ChunkType::ATOMIC_SECTOR);

        Ok(header)
    }

    pub fn read(cursor: &mut dyn Read, flag: FormatFlag) -> anyhow::Result<Self> {
        let header = ChunkHeader::read(cursor)?;
        check_ty!(header.ty, ChunkType::STRUCT);

        let _material_id_base = cursor.read_u32_le()?;
        let triangle_count = cursor.read_u32_le()?;
        let vertices_count = cursor.read_u32_le()?;
        let bbox_min = Vec3f::read(cursor)?;
        let bbox_max = Vec3f::read(cursor)?;
        let _unknown = cursor.read_u32_le()?;
        let _unknown2 = cursor.read_u32_le()?;

        let mut vertices = vec![];
        for _ in 0..vertices_count {
            vertices.push(Vec3f::read(cursor)?);
        }

        let normals = if flag.contains(FormatFlag::NORMALS) {
            let mut normals = vec![];
            for _ in 0..vertices_count {
                normals.push(Normal::read(cursor)?);
            }

            Some(normals)
        } else {
            None
        };

        let prelit_colors = if flag.contains(FormatFlag::PRELIT) {
            let mut colors = vec![];
            for _ in 0..vertices_count {
                colors.push(PrelitColor::read(cursor)?);
            }

            Some(colors)
        } else {
            None
        };

        let texcoord_set_count = flag.texcoord_set_count();
        let texcoords = if texcoord_set_count >= 1 {
            let mut texcoords = vec![];
            for _ in 0..vertices_count {
                texcoords.push(TexCoord::read(cursor)?);
            }

            Some(texcoords)
        } else {
            None
        };

        let texcoords2 = if texcoord_set_count >= 2 {
            let mut texcoords = vec![];
            for _ in 0..vertices_count {
                texcoords.push(TexCoord::read(cursor)?);
            }

            Some(texcoords)
        } else {
            None
        };

        let mut triangles = vec![];
        for _ in 0..triangle_count {
            let i0 = cursor.read_u16_le()?;
            let i1 = cursor.read_u16_le()?;
            let i2 = cursor.read_u16_le()?;
            let material = cursor.read_u16_le()?;
            triangles.push(Triangle {
                index: [i0, i1, i2],
                material,
            });
        }

        let extensions = Extension::read(cursor, vertices_count)?;

        Ok(Self {
            bbox_min,
            bbox_max,
            vertices,
            prelit_colors,
            normals,
            texcoords,
            texcoords2,
            triangles,
            extensions,
        })
    }
}
