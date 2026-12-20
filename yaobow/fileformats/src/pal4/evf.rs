use binrw::BinRead;
use serde::Serialize;

use crate::{
    rwbs::{ChunkHeader, Vec3f},
    utils::SizedString,
};

#[derive(Debug, BinRead, Serialize, Default)]
#[brw(little)]
pub struct EvfFile {
    pub count: u32,

    #[br(count = count)]
    pub events: Vec<EvfEvent>,
}

#[derive(Debug, BinRead, Serialize)]
#[brw(little)]
pub struct EvfEvent {
    pub name: SizedString,
    pub unknown: u32,
    pub event_class: u32,
    pub unknown3: SizedString,
    pub function: EvfFunctionInfo,

    pub vertex_count: u32,

    #[br(count = vertex_count)]
    pub vertices: Vec<EvfTrigger>,

    pub unknown4: u32,
    pub unknown5: u32,
    pub chunk: EvfClump,
}

impl EvfEvent {
    pub fn ignores_static_walls(&self) -> bool {
        self.event_class == 3
    }

    pub fn is_script_segment_trigger(&self) -> bool {
        !matches!(self.event_class, 3 | 4) && matches!(self.vertex_count, 4 | 8)
    }
}

#[derive(Debug, BinRead, Serialize)]
#[brw(little)]
pub struct EvfFunctionInfo {
    pub unknown: u32,
    pub unknown2: u32,
    pub scene: SizedString,
    pub block: SizedString,
    pub function: SizedString,
}

#[derive(Debug, BinRead, Serialize)]
#[brw(little)]
pub struct EvfTrigger {
    pub center: Vec3f,
    pub half_size: Vec3f,
    pub max: Vec3f,
    pub min: Vec3f,
    pub unknown: Vec3f,
    pub unknown2: Vec3f,
    pub unknown3: u32,
    pub unknown4: u32,
}

#[derive(Debug, Serialize)]
pub struct EvfClump {
    pub header: ChunkHeader,
}

impl BinRead for EvfClump {
    type Args<'a> = ();

    fn read_options<R: std::io::prelude::Read + std::io::prelude::Seek>(
        reader: &mut R,
        endian: binrw::Endian,
        args: Self::Args<'_>,
    ) -> binrw::prelude::BinResult<Self> {
        let header = ChunkHeader::read_options(reader, endian, args)?;

        // Looks like the clump is truncated and short by 0x20 bytes.
        reader.seek(std::io::SeekFrom::Current(
            header.length as i64 - 0xC - 0x20,
        ))?;

        Ok(Self { header })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn camera_and_wall_bypass_volumes_do_not_qualify_as_script_triggers() {
        for (event_class, vertex_count, expected) in
            [(0u32, 4, true), (3, 4, false), (4, 4, false), (4, 8, false)]
        {
            let mut record = vec![0; 40 + vertex_count * 80 + 20];
            record[8..12].copy_from_slice(&event_class.to_le_bytes());
            record[36..40].copy_from_slice(&(vertex_count as u32).to_le_bytes());
            let length_offset = record.len() - 8;
            record[length_offset..length_offset + 4].copy_from_slice(&44u32.to_le_bytes());
            let event = EvfEvent::read(&mut Cursor::new(record)).unwrap();
            assert_eq!(event.is_script_segment_trigger(), expected);
        }
    }
}
