use std::io::{self, Cursor, Read};

use byteorder::{LittleEndian, ReadBytesExt};

/// CSF point sequences used by native particle emitters.
#[derive(Debug)]
pub struct CsfFile {
    /// The original loader reads but does not check this word.
    pub version: u32,
    pub points: Vec<[f32; 3]>,
}

impl CsfFile {
    pub fn read(bytes: &[u8]) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid PAL3 CSF");
        let mut reader = Cursor::new(bytes);
        let mut magic = [0; 4];
        reader.read_exact(&mut magic)?;
        if magic != *b"csf\0" {
            return Err(invalid());
        }
        let version = reader.read_u32::<LittleEndian>()?;
        let count = reader.read_u32::<LittleEndian>()? as usize;
        if count == 0
            || count
                .checked_mul(12)
                .and_then(|size| size.checked_add(12))
                .filter(|&size| size <= bytes.len())
                .is_none()
        {
            return Err(invalid());
        }
        let mut points = Vec::new();
        points.try_reserve_exact(count).map_err(|_| invalid())?;
        for _ in 0..count {
            points.push([
                reader.read_f32::<LittleEndian>()?,
                reader.read_f32::<LittleEndian>()?,
                reader.read_f32::<LittleEndian>()?,
            ]);
        }
        Ok(Self { version, points })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_points_preserve_unchecked_version_and_coordinate_bits() {
        let mut bytes = b"csf\0".to_vec();
        for word in [777u32, 1, 0x80000000, 0x7fc00123, 3f32.to_bits()] {
            bytes.extend(word.to_le_bytes());
        }
        let csf = CsfFile::read(&bytes).unwrap();
        assert_eq!(csf.version, 777);
        assert_eq!(
            csf.points[0].map(f32::to_bits),
            [0x80000000, 0x7fc00123, 3f32.to_bits()]
        );
        for count in [0u32, 2, u32::MAX] {
            bytes[8..12].copy_from_slice(&count.to_le_bytes());
            assert!(CsfFile::read(&bytes).is_err());
        }
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        assert!(CsfFile::read(&bytes[..23]).is_err());
        bytes[0] = b'x';
        assert!(CsfFile::read(&bytes).is_err());
    }
}
