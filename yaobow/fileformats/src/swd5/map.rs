use binrw::{NullString, binrw};

use super::Sized32Big5String;

#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct Map {
    pub header: MapFileHeader,
    pub texture_chunk: MapTextureChunk,
    pub terrain_chunk: MapTerrainChunk,
    #[br(temp)]
    #[bw(calc = models.len() as u32)]
    pub model_count: u32,
    #[br(count = model_count, args { inner: (header.version,) })]
    #[bw(args(header.version))]
    pub models: Vec<MapModel>,
}

#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct MapFileHeader {
    pub terraform: NullString,
    pub version: u32,
    pub terrain: NullString,
}

#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct ChunkHeader {
    pub unknown1: u32,
    pub unknown2: u32,
    pub unknown3: u32,
    pub unknown4: u32,
    pub unknown5: u32,
    pub unknown6: f32,
    pub chunk_size: u32,
}

#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct MapTextureChunk {
    pub header: ChunkHeader,

    #[br(count = header.chunk_size)]
    pub data: Vec<u8>,
}

#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct MapTerrainChunk {
    pub header: ChunkHeader,

    #[br(count = header.chunk_size)]
    pub data: Vec<u8>,
}

#[binrw]
#[brw(little)]
#[brw(import(version: u32))]
#[derive(Debug)]
pub struct MapModel {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: f32,
    pub unknown3: u8,
    #[brw(if(version >= 4))]
    pub unknown4: [f32; 6],
    #[brw(if(version >= 5))]
    pub unknown5: u32,
    pub model_file: Sized32Big5String,
    #[br(temp, assert(terminator == 0))]
    #[bw(calc = 0)]
    pub terminator: u8,
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use binrw::BinRead;

    use super::*;

    #[test]
    fn reads_multiple_placed_models_and_their_filename_terminators() {
        let mut bytes = b"TERRAFORM\0\x06\0\0\0TERRAIN\0".to_vec();
        bytes.extend([0; 56]);
        bytes.extend(2u32.to_le_bytes());
        for (x, scale, name) in [(12.0f32, 1.0f32, "ground.dff"), (30.0, 0.5, "prop.dff")] {
            for value in [x, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, scale] {
                bytes.extend(value.to_le_bytes());
            }
            bytes.extend([0; 29]);
            bytes.extend((name.len() as u32).to_le_bytes());
            bytes.extend(name.as_bytes());
            bytes.push(0);
        }
        let map = Map::read(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(map.models.len(), 2);
        assert_eq!(map.models[0].model_file.to_string(), "ground.dff");
        assert_eq!(map.models[1].model_file.to_string(), "prop.dff");
        assert_eq!(map.models[1].translation, [30.0, 0.0, 0.0]);
        assert_eq!(map.models[1].scale, 0.5);
    }
}
