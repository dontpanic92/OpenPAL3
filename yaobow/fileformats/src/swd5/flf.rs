use std::io::{Read, Seek, SeekFrom};

use anyhow::ensure;
use byteorder::{LittleEndian, ReadBytesExt};

#[derive(Debug, PartialEq)]
pub struct FieldFog {
    pub rgb: [u8; 3],
    pub start: f32,
    pub end: f32,
}

impl FieldFog {
    pub fn read(reader: &mut (impl Read + Seek)) -> anyhow::Result<Self> {
        let mut magic = [0; 4];
        reader.read_exact(&mut magic)?;
        ensure!(
            matches!(&magic, b"FL2\0" | b"FL3\0"),
            "unsupported SWD field environment format"
        );

        reader.seek(SeekFrom::Current(0x28 - 4))?;
        let [r, g, b, _] = reader.read_u32::<LittleEndian>()?.to_le_bytes();
        reader.seek(SeekFrom::Current(0xfc - 0x2c))?;
        let start = reader.read_f32::<LittleEndian>()?;
        let end = reader.read_f32::<LittleEndian>()?;
        ensure!(
            start.is_finite() && end.is_finite(),
            "non-finite field fog distances"
        );
        Ok(Self {
            rgb: [r, g, b],
            start,
            end,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn reads_common_fl2_and_fl3_fog_fields() {
        for (magic, len) in [(b"FL2\0", 264), (b"FL3\0", 273)] {
            let mut bytes = vec![0; len];
            bytes[..4].copy_from_slice(magic);
            bytes[0x28..0x2c].copy_from_slice(&[21, 54, 213, 255]);
            bytes[0xfc..0x100].copy_from_slice(&237.5_f32.to_le_bytes());
            bytes[0x100..0x104].copy_from_slice(&940_f32.to_le_bytes());
            assert_eq!(
                FieldFog::read(&mut Cursor::new(&bytes)).unwrap(),
                FieldFog {
                    rgb: [21, 54, 213],
                    start: 237.5,
                    end: 940.,
                }
            );
            assert!(FieldFog::read(&mut Cursor::new(&bytes[..0x103])).is_err());
        }
    }
}
