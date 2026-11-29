use std::io::{self, ErrorKind};

const TRACK_SIZE: usize = 204;
const TRACK_COUNT: usize = 2000;
const GROUP_COUNT: usize = 100;
const GROUP_CAPACITY: usize = 50;
const GROUP_OFFSET: usize = TRACK_SIZE * TRACK_COUNT + TRACK_COUNT;
const FILE_SIZE: usize = GROUP_OFFSET + GROUP_COUNT * GROUP_CAPACITY * 4;

#[derive(Debug, Clone, Copy)]
pub struct CameraTrack {
    pub duration: f32,
    /// XYZ followed by yaw, pitch and roll in radians.
    pub start: [f32; 6],
    pub end: [f32; 6],
    pub flags: [u8; 16],
    pub acceleration: [f32; 4],
}

pub struct CameraCatalog {
    bytes: Vec<u8>,
}

impl CameraCatalog {
    /// Native 0x504fe8/0x504fff/0x505010 reads three fixed blocks.
    /// Serialized task pointers and runtime masks are never followed.
    pub fn read(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() != FILE_SIZE {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "Invalid PAL3 camera table size",
            ));
        }
        Ok(Self {
            bytes: bytes.to_vec(),
        })
    }

    pub fn group(&self, group: usize) -> io::Result<Vec<CameraTrack>> {
        if group >= GROUP_COUNT {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Invalid PAL3 camera group",
            ));
        }
        let mut tracks = vec![];
        let offset = GROUP_OFFSET + group * GROUP_CAPACITY * 4;
        for index in 0..GROUP_CAPACITY {
            let start = offset + index * 4;
            let id = i32::from_le_bytes(self.bytes[start..start + 4].try_into().unwrap());
            if id == -1 {
                break;
            }
            if !(0..TRACK_COUNT as i32).contains(&id) {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "Invalid PAL3 camera track ID",
                ));
            }
            let record = &self.bytes[id as usize * TRACK_SIZE..(id as usize + 1) * TRACK_SIZE];
            let float = |offset| f32::from_le_bytes(record[offset..offset + 4].try_into().unwrap());
            tracks.push(CameraTrack {
                duration: float(0x1c),
                start: std::array::from_fn(|i| float(0x20 + i * 4)),
                end: std::array::from_fn(|i| float(0x38 + i * 4)),
                flags: record[0x58..0x68].try_into().unwrap(),
                acceleration: std::array::from_fn(|i| float(0x74 + i * 4)),
            });
        }
        Ok(tracks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_stop_at_native_sentinel_and_reject_invalid_references() {
        let mut bytes = vec![0; FILE_SIZE];
        bytes[GROUP_OFFSET..GROUP_OFFSET + 4].copy_from_slice(&7i32.to_le_bytes());
        bytes[GROUP_OFFSET + 4..GROUP_OFFSET + 8].copy_from_slice(&(-1i32).to_le_bytes());
        bytes[GROUP_OFFSET + 8..GROUP_OFFSET + 12].copy_from_slice(&i32::MAX.to_le_bytes());
        bytes[7 * TRACK_SIZE + 0x1c..7 * TRACK_SIZE + 0x20].copy_from_slice(&0.8f32.to_le_bytes());
        let catalog = CameraCatalog::read(&bytes).unwrap();
        assert_eq!(catalog.group(0).unwrap().len(), 1);
        assert_eq!(catalog.group(0).unwrap()[0].duration, 0.8);
        assert!(catalog.group(100).is_err());
        bytes[GROUP_OFFSET..GROUP_OFFSET + 4].copy_from_slice(&2000i32.to_le_bytes());
        assert!(CameraCatalog::read(&bytes).unwrap().group(0).is_err());
        assert!(CameraCatalog::read(&bytes[..FILE_SIZE - 1]).is_err());
    }
}
