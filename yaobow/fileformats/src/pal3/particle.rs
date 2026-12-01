use std::io::{self, Cursor, Read, Seek, SeekFrom};

use byteorder::{LittleEndian, ReadBytesExt};

pub const CURVE_SAMPLES: usize = 101;
const CURVE_BYTES: usize = 0x14b4;
const PARAMETER_BYTES: usize = 0x168 + 4 * CURVE_BYTES;

/// Neutral PAR records recovered from the original DLL's loaders. Unknown
/// settings and unused floating-point payloads remain raw words, not pointers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParticleCurve {
    /// Native in-memory order: serialized +c8/+d4 triples are exchanged.
    pub metadata: [u32; 56],
    pub controls: [u32; 180],
    /// Three channels of [time bits, value bits, auxiliary word].
    pub samples: [[[u32; 3]; CURVE_SAMPLES]; 3],
}

#[derive(Debug)]
pub struct ParticleParameters {
    pub name: [u8; 32],
    pub header: [u32; 6],
    pub texture: [u8; 256],
    pub settings: [u32; 12],
    pub curves: [ParticleCurve; 4],
}

#[derive(Debug)]
pub struct ParticleEmitter {
    pub name: [u8; 64],
    pub vectors: [u32; 6],
    pub kind: u32,
    /// Present after version 0x10000; includes the referenced CSF shape name.
    pub shape: Option<([u8; 64], u32)>,
    pub settings: [u32; 4],
    pub word_pair: u64,
    pub scalar_words: [u32; 6],
    pub curves: [ParticleCurve; 6],
}

#[derive(Debug)]
pub struct ParticleGroup {
    pub name: [u8; 64],
    pub parameter: u32,
    pub emitter: u32,
    /// Original loading overwrites this with ParticleFile::capacity_per_group.
    pub serialized_capacity: u32,
}

#[derive(Debug)]
pub struct ParticleFile {
    pub version: u32,
    pub capacity_per_group: u32,
    pub settings: [u32; 2],
    pub space_scale: f32,
    pub parameters: Vec<ParticleParameters>,
    pub emitters: Vec<ParticleEmitter>,
    pub groups: Vec<ParticleGroup>,
}

impl ParticleFile {
    pub fn read(bytes: &[u8]) -> io::Result<Self> {
        let mut reader = Cursor::new(bytes);
        if read_bytes::<6>(&mut reader)? != *b"sgpar\0" {
            return Err(invalid());
        }
        let version = reader.read_u32::<LittleEndian>()?;
        if !matches!(version, 0x10000 | 0x10001) {
            return Err(invalid());
        }
        let capacity_per_group = reader.read_u32::<LittleEndian>()?;
        let settings = read_words(&mut reader)?;
        let space_scale = if version > 0x10000 {
            reader.read_f32::<LittleEndian>()?
        } else {
            1.
        };
        let [parameters, emitters, groups] = read_words::<3>(&mut reader)?.map(|v| v as usize);
        let emitter_bytes = if version > 0x10000 { 208 } else { 140 } + 6 * CURVE_BYTES;
        let required = parameters
            .checked_mul(PARAMETER_BYTES)
            .and_then(|n| emitters.checked_mul(emitter_bytes)?.checked_add(n))
            .and_then(|n| groups.checked_mul(76)?.checked_add(n))
            .and_then(|n| n.checked_add(reader.position() as usize))
            .filter(|&n| n <= bytes.len())
            .ok_or_else(invalid)?;
        let parameters = read_vec(&mut reader, parameters, |reader| {
            Ok(ParticleParameters {
                name: read_bytes(reader)?,
                header: read_words(reader)?,
                texture: read_bytes(reader)?,
                settings: read_words(reader)?,
                curves: read_curves(reader)?,
            })
        })?;
        let emitters = read_vec(&mut reader, emitters, |reader| {
            Ok(ParticleEmitter {
                name: read_bytes(reader)?,
                vectors: read_words(reader)?,
                kind: reader.read_u32::<LittleEndian>()?,
                shape: if version > 0x10000 {
                    Some((read_bytes(reader)?, reader.read_u32::<LittleEndian>()?))
                } else {
                    None
                },
                settings: read_words(reader)?,
                word_pair: reader.read_u64::<LittleEndian>()?,
                scalar_words: read_words(reader)?,
                curves: read_curves(reader)?,
            })
        })?;
        let groups = read_vec(&mut reader, groups, |reader| {
            let group = ParticleGroup {
                name: read_bytes(reader)?,
                parameter: reader.read_u32::<LittleEndian>()?,
                emitter: reader.read_u32::<LittleEndian>()?,
                serialized_capacity: reader.read_u32::<LittleEndian>()?,
            };
            if group.parameter as usize >= parameters.len()
                || group.emitter as usize >= emitters.len()
            {
                return Err(invalid());
            }
            Ok(group)
        })?;
        debug_assert_eq!(reader.position() as usize, required);
        Ok(Self {
            version,
            capacity_per_group,
            settings,
            space_scale,
            parameters,
            emitters,
            groups,
        })
    }
}

fn read_curve(reader: &mut Cursor<&[u8]>) -> io::Result<ParticleCurve> {
    let mut metadata = read_words::<56>(reader)?;
    let (left, right) = metadata.split_at_mut(53);
    left[50..53].swap_with_slice(&mut right[..3]);
    // Original control loaders skip this entire serialized editor block.
    reader.seek(SeekFrom::Current(0x2d0))?;
    let controls = read_words(reader)?;
    let mut samples = [[[0; 3]; CURVE_SAMPLES]; 3];
    for channel in &mut samples {
        for sample in channel {
            *sample = read_words(reader)?;
        }
    }
    Ok(ParticleCurve {
        metadata,
        controls,
        samples,
    })
}

fn read_curves<const N: usize>(reader: &mut Cursor<&[u8]>) -> io::Result<[ParticleCurve; N]> {
    Ok(read_vec(reader, N, read_curve)?.try_into().ok().unwrap())
}

fn read_vec<T>(
    reader: &mut Cursor<&[u8]>,
    count: usize,
    mut read: impl FnMut(&mut Cursor<&[u8]>) -> io::Result<T>,
) -> io::Result<Vec<T>> {
    let mut result = Vec::new();
    result.try_reserve_exact(count).map_err(io::Error::other)?;
    for _ in 0..count {
        result.push(read(reader)?);
    }
    Ok(result)
}

fn read_bytes<const N: usize>(reader: &mut Cursor<&[u8]>) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_words<const N: usize>(reader: &mut Cursor<&[u8]>) -> io::Result<[u32; N]> {
    let mut words = [0; N];
    reader.read_u32_into::<LittleEndian>(&mut words)?;
    Ok(words)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid PAL3 particle data")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(version: u32) -> Vec<u8> {
        let mut bytes = b"sgpar\0".to_vec();
        for word in [version, 400, 0, 0] {
            bytes.extend(word.to_le_bytes());
        }
        if version > 0x10000 {
            bytes.extend(1f32.to_le_bytes());
        }
        for _ in 0..3 {
            bytes.extend(1u32.to_le_bytes());
        }
        bytes.resize(
            bytes.len()
                + PARAMETER_BYTES
                + if version > 0x10000 { 208 } else { 140 }
                + 6 * CURVE_BYTES
                + 76,
            0,
        );
        bytes
    }

    #[test]
    fn versions_preserve_native_curve_layout_and_group_capacity_override_input() {
        for version in [0x10000, 0x10001] {
            let mut bytes = fixture(version);
            let header = if version > 0x10000 { 38 } else { 34 };
            let curve = header + 0x168;
            bytes[curve + 200..curve + 204].copy_from_slice(&17u32.to_le_bytes());
            bytes[curve + 212..curve + 216].copy_from_slice(&23u32.to_le_bytes());
            bytes[curve + 224..curve + 944].fill(0xff);
            bytes[curve + 944..curve + 948].copy_from_slice(&31u32.to_le_bytes());
            let end = bytes.len();
            bytes[end - 4..].copy_from_slice(&999u32.to_le_bytes());
            let decoded = ParticleFile::read(&bytes).unwrap();
            assert_eq!(decoded.parameters[0].curves[0].metadata[50], 23);
            assert_eq!(decoded.parameters[0].curves[0].metadata[53], 17);
            assert_eq!(decoded.parameters[0].curves[0].controls[0], 31);
            assert_eq!(decoded.capacity_per_group, 400);
            assert_eq!(decoded.groups[0].serialized_capacity, 999);
            assert_eq!(decoded.emitters[0].shape.is_some(), version > 0x10000);
        }
    }

    #[test]
    fn malformed_counts_references_versions_and_truncated_blocks_reject() {
        let bytes = fixture(0x10001);
        for length in [0, 6, 10, 37, 38, bytes.len() - 1] {
            assert!(ParticleFile::read(&bytes[..length]).is_err());
        }
        for (offset, value) in [
            (0, 0u32),
            (6, 0x10002),
            (26, u32::MAX),
            (30, u32::MAX),
            (34, u32::MAX),
        ] {
            let mut malformed = bytes.clone();
            malformed[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(ParticleFile::read(&malformed).is_err());
        }
        for offset in [bytes.len() - 12, bytes.len() - 8] {
            let mut malformed = bytes.clone();
            malformed[offset..offset + 4].copy_from_slice(&1u32.to_le_bytes());
            assert!(ParticleFile::read(&malformed).is_err());
        }
    }
}
