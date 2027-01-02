use std::{collections::HashMap, io::SeekFrom};

use byteorder::{LittleEndian, ReadBytesExt};
use common::read_ext::ReadExt;

use crate::utils::{SeekRead, to_big5_string};

#[derive(Debug)]
pub struct MapsData {
    pub maps: Vec<MapData>,
    pub music: HashMap<u16, MapMusic>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapMusic {
    pub first: u16,
    pub second: u16,
    pub mode: u16,
}

impl MapsData {
    pub fn read(reader: &mut dyn SeekRead) -> anyhow::Result<Self> {
        reader.seek(SeekFrom::Start(8))?;
        let start = reader.read_u16_le()?;
        let start = start as u64 * 16;

        reader.seek(SeekFrom::Start(start))?;
        let _length = reader.read_u32_le()?;
        let map_start = reader.read_u32_le()?;
        reader.seek(SeekFrom::Start(start + 0x18))?;
        let music_start = reader.read_u32_le()?;

        reader.seek(SeekFrom::Start(start + map_start as u64))?;
        let mut maps = Vec::new();
        while let Some(map) = MapData::read(reader)? {
            maps.push(map);
        }

        let mut music = HashMap::new();
        if music_start != 0 {
            reader.seek(SeekFrom::Start(start + u64::from(music_start)))?;
            loop {
                let id = reader.read_u16_le()?;
                if id == u16::MAX {
                    break;
                }
                let record = MapMusic {
                    first: reader.read_u16_le()?,
                    second: reader.read_u16_le()?,
                    mode: reader.read_u16_le()?,
                };
                music.entry(id).or_insert(record);
            }
        }

        Ok(Self { maps, music })
    }
}

#[derive(Debug)]
pub struct MapData {
    pub id: i16,
    pub unknown: [i16; 11],
    pub file_name: String,
    pub map_name: String,
}

impl MapData {
    pub fn fog_enabled(&self) -> bool {
        self.unknown[0] != 0
    }

    pub fn read(reader: &mut dyn SeekRead) -> anyhow::Result<Option<Self>> {
        let id = reader.read_i16::<LittleEndian>()?;
        if id == -1 {
            return Ok(None);
        }

        let mut unknown = [0; 11];
        for i in 0..11 {
            unknown[i] = reader.read_i16::<LittleEndian>()?;
        }

        let file_name = Self::read_string(reader)?;
        let map_name = Self::read_string(reader)?;

        Ok(Some(Self {
            id,
            unknown,
            file_name,
            map_name,
        }))
    }

    fn read_string(reader: &mut dyn SeekRead) -> anyhow::Result<String> {
        let mut buf = vec![];
        loop {
            let sig = reader.read_u16_le()?;
            if sig == 0x5125 {
                break;
            }

            reader.seek(SeekFrom::Current(-2))?;
            let byte = reader.read_u8()?;
            buf.push(byte);
        }

        Ok(to_big5_string(&buf)?)
    }
}
