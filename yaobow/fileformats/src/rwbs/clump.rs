use std::io::Read;

use common::read_ext::ReadExt;
use serde::Serialize;

use crate::rwbs::{ChunkHeader, ChunkType, check_ty, extension::Extension};

use super::{atomic::Atomic, frame::Frame, geometry::Geometry};

#[derive(Debug, Serialize)]
pub struct Clump {
    pub header: ChunkHeader,
    pub light_count: u32,
    pub camera_count: u32,
    pub camera_frames: Vec<u32>,
    pub frames: Vec<Frame>,
    pub geometries: Vec<Geometry>,
    pub atomics: Vec<Atomic>,
    pub extensions: Vec<Extension>,
}

impl Clump {
    pub fn read(cursor: &mut dyn Read) -> anyhow::Result<Self> {
        let header = ChunkHeader::read(cursor)?;
        check_ty!(header.ty, ChunkType::STRUCT);

        let atomic_count = cursor.read_u32_le()?;
        let light_count = cursor.read_u32_le()?;
        let camera_count = cursor.read_u32_le()?;

        let header = ChunkHeader::read(cursor)?;
        check_ty!(header.ty, ChunkType::FRAME_LIST);

        let frames = Self::read_frame_list(cursor)?;

        let header = ChunkHeader::read(cursor)?;
        check_ty!(header.ty, ChunkType::GEOMETRY_LIST);

        let geometries = Self::read_geometry_list(cursor)?;

        let mut atomics = vec![];
        for _ in 0..atomic_count {
            let header = ChunkHeader::read(cursor)?;
            check_ty!(header.ty, ChunkType::ATOMIC);

            let atomic = Atomic::read(cursor)?;
            atomics.push(atomic);
        }

        // Lights and cameras each follow a STRUCT containing their frame index.
        for _ in 0..light_count {
            Self::read_framed_object(cursor, ChunkType::LIGHT)?;
        }
        let camera_frames = (0..camera_count)
            .map(|_| Self::read_framed_object(cursor, ChunkType::CAMERA))
            .collect::<anyhow::Result<Vec<_>>>()?;

        let extensions = Extension::read(cursor, 0)?;

        Ok(Self {
            header,
            light_count,
            camera_count,
            camera_frames,
            frames,
            geometries,
            atomics,
            extensions,
        })
    }

    fn read_framed_object(cursor: &mut dyn Read, ty: ChunkType) -> anyhow::Result<u32> {
        let header = ChunkHeader::read(cursor)?;
        check_ty!(header.ty, ChunkType::STRUCT);
        anyhow::ensure!(header.length == 4, "invalid clump object frame index size");
        let frame = cursor.read_u32_le()?;
        let header = ChunkHeader::read(cursor)?;
        check_ty!(header.ty, ty);
        let length = u64::from(header.length);
        let copied = std::io::copy(&mut cursor.take(length), &mut std::io::sink())?;
        anyhow::ensure!(copied == length, "truncated clump object");
        Ok(frame)
    }

    pub(crate) fn read_frame_list(cursor: &mut dyn Read) -> anyhow::Result<Vec<Frame>> {
        let header = ChunkHeader::read(cursor)?;
        check_ty!(header.ty, ChunkType::STRUCT);

        let frame_count = cursor.read_u32_le()?;
        let mut frames = vec![];

        for _ in 0..frame_count {
            let frame = Frame::read(cursor)?;
            frames.push(frame);
        }

        for i in 0..frame_count {
            let extensions = Extension::read(cursor, 0)?;
            frames[i as usize].set_extensions(extensions);
        }

        Ok(frames)
    }

    pub(crate) fn read_geometry_list(cursor: &mut dyn Read) -> anyhow::Result<Vec<Geometry>> {
        let header = ChunkHeader::read(cursor)?;
        check_ty!(header.ty, ChunkType::STRUCT);

        let count = cursor.read_u32_le()?;
        let mut geometries = vec![];
        for _ in 0..count {
            let header = ChunkHeader::read(cursor)?;
            check_ty!(header.ty, ChunkType::GEOMETRY);

            let geometry = Geometry::read(cursor)?;
            geometries.push(geometry);
        }

        Ok(geometries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rwbs::read_dff;

    fn chunk(ty: ChunkType, body: &[u8]) -> Vec<u8> {
        let mut bytes = ty.0.to_le_bytes().to_vec();
        bytes.extend((body.len() as u32).to_le_bytes());
        bytes.extend(0x1c020024u32.to_le_bytes());
        bytes.extend(body);
        bytes
    }

    #[test]
    fn reads_dff_light_and_camera_records_before_clump_extensions() {
        let frames = chunk(ChunkType::STRUCT, &0u32.to_le_bytes());
        let mut clump = chunk(ChunkType::STRUCT, &[0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]);
        clump.extend(chunk(ChunkType::FRAME_LIST, &frames));
        clump.extend(chunk(ChunkType::GEOMETRY_LIST, &frames));
        clump.extend(chunk(ChunkType::STRUCT, &1u32.to_le_bytes()));
        clump.extend(chunk(ChunkType::LIGHT, &[0; 48]));
        clump.extend(chunk(ChunkType::STRUCT, &2u32.to_le_bytes()));
        clump.extend(chunk(ChunkType::CAMERA, &[0; 106]));
        clump.extend(chunk(ChunkType::EXTENSION, &[]));

        let dff = chunk(ChunkType::CLUMP, &clump).repeat(2);
        let clumps = read_dff(&dff).unwrap();
        assert_eq!(clumps.len(), 2);
        assert_eq!(clumps[0].camera_frames, [2]);
    }
}
