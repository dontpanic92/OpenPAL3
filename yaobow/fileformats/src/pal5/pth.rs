//! PAL5/PAL5Q map-local `PathFile.pth` camera tracks.

use std::collections::HashMap;
use std::io::{self, ErrorKind};

#[derive(Debug, Default)]
pub struct PathFile {
    tracks: HashMap<Vec<u8>, CameraTrack>,
}

#[derive(Debug)]
pub struct CameraTrack {
    pub points: Vec<[f32; 3]>,
    /// Authored pairs of normalized track progress and distance fraction.
    pub remap: Vec<[f32; 2]>,
}

impl PathFile {
    pub fn read(mut data: &[u8]) -> io::Result<Self> {
        let count = read_count(&mut data)?;
        let mut tracks = HashMap::new();
        for _ in 0..count {
            let name_len = read_count(&mut data)?;
            let name = take(&mut data, name_len)?;
            if name.is_empty() || name.contains(&0) {
                return Err(invalid("invalid PTH track name"));
            }
            let points = read_vectors(&mut data)?;
            let remap = read_vectors(&mut data)?;
            if tracks
                .insert(name.to_vec(), CameraTrack { points, remap })
                .is_some()
            {
                return Err(invalid("duplicate PTH track name"));
            }
        }
        if !data.is_empty() {
            return Err(invalid("trailing bytes in PTH file"));
        }
        Ok(Self { tracks })
    }

    pub fn get(&self, name: &[u8]) -> Option<&CameraTrack> {
        self.tracks.get(name)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

fn take<'a>(data: &mut &'a [u8], len: usize) -> io::Result<&'a [u8]> {
    let (head, tail) = data
        .split_at_checked(len)
        .ok_or_else(|| io::Error::new(ErrorKind::UnexpectedEof, "truncated PTH record"))?;
    *data = tail;
    Ok(head)
}

fn read_count(data: &mut &[u8]) -> io::Result<usize> {
    let mut bytes = [0; 4];
    bytes.copy_from_slice(take(data, 4)?);
    Ok(u32::from_le_bytes(bytes) as usize)
}

fn read_vectors<const N: usize>(data: &mut &[u8]) -> io::Result<Vec<[f32; N]>> {
    let count = read_count(data)?;
    let len = count
        .checked_mul(N * 4)
        .ok_or_else(|| invalid("invalid PTH vector count"))?;
    take(data, len)?
        .chunks_exact(N * 4)
        .map(|vector| {
            let values = std::array::from_fn(|i| {
                let mut bytes = [0; 4];
                bytes.copy_from_slice(&vector[i * 4..(i + 1) * 4]);
                f32::from_le_bytes(bytes)
            });
            if values.iter().all(|v| v.is_finite()) {
                Ok(values)
            } else {
                Err(invalid("non-finite PTH vector"))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_track(data: &mut Vec<u8>, name: &[u8], x: f32, remap: [f32; 2]) {
        data.extend((name.len() as u32).to_le_bytes());
        data.extend(name);
        data.extend(2u32.to_le_bytes());
        for value in [x, 7., 8., x + 10., 9., 10.] {
            data.extend(value.to_le_bytes());
        }
        data.extend(2u32.to_le_bytes());
        for value in [0., 0., remap[0], remap[1]] {
            data.extend(value.to_le_bytes());
        }
    }

    #[test]
    fn reads_named_tracks_and_preserves_asymmetric_remap_pairs() {
        let mut bytes = 2u32.to_le_bytes().to_vec();
        add_track(&mut bytes, b"camera", 3., [1., 1.]);
        add_track(&mut bytes, b"guide", 20., [0.8, 1.]);
        let paths = PathFile::read(&bytes).unwrap();
        assert_eq!(paths.get(b"camera").unwrap().points[1], [13., 9., 10.]);
        assert_eq!(paths.get(b"guide").unwrap().remap[1], [0.8, 1.]);
        assert!(paths.get(b"missing").is_none());
    }

    #[test]
    fn rejects_truncated_and_duplicate_tracks() {
        let mut bytes = 2u32.to_le_bytes().to_vec();
        add_track(&mut bytes, b"same", 3., [1., 1.]);
        assert_eq!(
            PathFile::read(&bytes).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
        add_track(&mut bytes, b"same", 20., [1., 1.]);
        assert_eq!(
            PathFile::read(&bytes).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}
