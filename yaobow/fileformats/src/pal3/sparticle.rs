use std::io;

use byteorder::{LittleEndian as Le, ReadBytesExt};

const MAGIC: &[u8] = b"__PARTICLE_EFFECT(Softstar_Ltd)_EXPORT__";

#[derive(Debug)]
pub struct SParticleFile {
    pub groups: Vec<SParticleGroup>,
    pub blend: u32,
    pub transform_flags: [u32; 4],
}

#[derive(Debug)]
pub struct SParticleGroup {
    pub texture: String,
    pub capacity: usize,
    pub settings: [u32; 2],
    pub frames: Vec<[f32; 4]>,
    pub keys: Vec<SParticleEmitter>,
}

#[derive(Debug)]
pub enum SParticleShape {
    Point,
    Disc(f32),
    Box { min: [f32; 3], max: [f32; 3] },
    Points(Vec<[f32; 3]>),
}

#[derive(Debug)]
pub struct SParticleEmitter {
    pub time: f32,
    pub position: [f32; 3],
    pub rate: [u32; 2],
    pub shape: SParticleShape,
    pub path: Option<(f32, Vec<[f32; 3]>)>,
    pub velocity: [[f32; 3]; 2],
    pub angle_z: [f32; 2],
    pub spin_z: [f32; 2],
    pub color: [[f32; 4]; 2],
    pub life: [f32; 2],
    pub size: [f32; 2],
    pub frame: [u32; 2],
    pub modifiers: [SParticleModifier; 6],
    pub tail: [u32; 4],
}

#[derive(Debug)]
pub struct SParticleModifier {
    pub kind: u32,
    pub values: Vec<f32>,
}

impl SParticleFile {
    pub fn read(mut data: &[u8]) -> io::Result<Self> {
        let version = data.read_f32::<Le>()?;
        let count = data.read_u32::<Le>()? as usize;
        if version != 1. || !take(&mut data, 256)?.starts_with(MAGIC) || count == 0 {
            return Err(invalid());
        }
        let groups = records(&mut data, count, 544, SParticleGroup::read)?;
        let blend = data.read_u32::<Le>()?;
        let transform_flags = words(&mut data)?;
        // The native reader closes here; some shipped exports retain a stale suffix.
        if groups.iter().map(|group| group.capacity).sum::<usize>() > 65_536 {
            return Err(invalid());
        }
        Ok(Self {
            groups,
            blend,
            transform_flags,
        })
    }
}

impl SParticleGroup {
    fn read(data: &mut &[u8]) -> io::Result<Self> {
        let mut header = take(data, 544)?;
        let [_, capacity, _, flag_a, flag_b, frames, keys] = words(&mut header)?;
        let name = &header[256..512];
        let end = name.iter().position(|&b| b == 0).ok_or_else(invalid)?;
        let texture = std::str::from_utf8(&name[..end])
            .map_err(|_| invalid())?
            .replace('\\', "/")
            .to_ascii_lowercase();
        if texture
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | "..") || part.contains(':'))
            || capacity > 16_384
            || frames == 0
            || keys == 0
        {
            return Err(invalid());
        }
        let frames = records(data, frames as usize, 16, floats)?;
        let keys = records(data, keys as usize, 144, SParticleEmitter::read)?;
        if keys.windows(2).any(|pair| pair[0].time > pair[1].time) {
            return Err(invalid());
        }
        Ok(Self {
            texture,
            capacity: capacity as usize,
            settings: [flag_a, flag_b],
            frames,
            keys,
        })
    }
}

impl SParticleEmitter {
    fn read(data: &mut &[u8]) -> io::Result<Self> {
        let [time] = floats(data)?;
        let position = floats(data)?;
        let rate = words(data)?;
        let shape = match data.read_u32::<Le>()? {
            0 => SParticleShape::Point,
            1 => {
                let [radius] = floats(data)?;
                SParticleShape::Disc(radius)
            }
            2 => SParticleShape::Box {
                min: floats(data)?,
                max: floats(data)?,
            },
            3 => SParticleShape::Points(points(data)?),
            _ => return Err(invalid()),
        };
        let path = if data.read_u32::<Le>()? != 0 {
            let [rate] = floats(data)?;
            Some((rate, points(data)?))
        } else {
            None
        };
        let velocity = [floats(data)?, floats(data)?];
        let angle_z = floats(data)?;
        let spin_z = floats(data)?;
        let [r0, g0, b0, r1, g1, b1, a0, a1] = floats(data)?;
        let life = floats(data)?;
        let size = floats(data)?;
        let frame = words(data)?;
        let modifiers = [
            modifier(data, &[0, 0, 3, 4, 0, 0, 0])?,
            modifier(data, &[0, 0, 0])?,
            modifier(data, &[0, 0, 6])?,
            modifier(data, &[0, 0, 0])?,
            modifier(data, &[0, 1, 1])?,
            modifier(data, &[0, 4])?,
        ];
        let tail = words(data)?;
        if time < 0. || life.iter().any(|&v| v < 0.) || rate.iter().any(|&v| v > 100_000) {
            return Err(invalid());
        }
        Ok(Self {
            time,
            position,
            rate,
            shape,
            path,
            velocity,
            angle_z,
            spin_z,
            color: [[r0, g0, b0, a0], [r1, g1, b1, a1]],
            life,
            size,
            frame,
            modifiers,
            tail,
        })
    }
}

fn modifier(data: &mut &[u8], sizes: &[usize]) -> io::Result<SParticleModifier> {
    let kind = data.read_u32::<Le>()?;
    let size = *sizes.get(kind as usize).ok_or_else(invalid)?;
    let values = records(data, size, 4, |data| {
        let [value] = floats(data)?;
        Ok(value)
    })?;
    Ok(SParticleModifier { kind, values })
}

fn points(data: &mut &[u8]) -> io::Result<Vec<[f32; 3]>> {
    let count = data.read_u32::<Le>()? as usize;
    records(data, count, 12, floats)
}

fn records<T>(
    data: &mut &[u8],
    count: usize,
    min_bytes: usize,
    read: impl Fn(&mut &[u8]) -> io::Result<T>,
) -> io::Result<Vec<T>> {
    if count > data.len() / min_bytes {
        return Err(invalid());
    }
    (0..count).map(|_| read(data)).collect()
}

fn words<const N: usize>(data: &mut &[u8]) -> io::Result<[u32; N]> {
    let mut result = [0; N];
    data.read_u32_into::<Le>(&mut result)?;
    Ok(result)
}

fn floats<const N: usize>(data: &mut &[u8]) -> io::Result<[f32; N]> {
    let result = words::<N>(data)?.map(f32::from_bits);
    if result.iter().any(|v| !v.is_finite()) {
        return Err(invalid());
    }
    Ok(result)
}

fn take<'a>(data: &mut &'a [u8], size: usize) -> io::Result<&'a [u8]> {
    let (result, remaining) = data.split_at_checked(size).ok_or_else(invalid)?;
    *data = remaining;
    Ok(result)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid PAL3A SParticle record")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_group_with_atlas_and_bounded_variable_shape() {
        let mut bytes = vec![0; 264 + 544];
        bytes[..4].copy_from_slice(&1f32.to_le_bytes());
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        bytes[8..8 + MAGIC.len()].copy_from_slice(MAGIC);
        bytes[268..272].copy_from_slice(&12u32.to_le_bytes());
        bytes[284..288].copy_from_slice(&2u32.to_le_bytes());
        bytes[288..292].copy_from_slice(&1u32.to_le_bytes());
        bytes[548..559].copy_from_slice(b"Media\\a.tga");
        for value in [0f32, 0., 0.5, 1., 0.5, 0., 1., 1.] {
            bytes.extend(value.to_le_bytes());
        }
        for value in [0u32, 0, 0, 0, 10, 10, 3, 1] {
            bytes.extend(value.to_le_bytes());
        }
        let count = bytes.len() - 4;
        for value in [2f32, 3., 4.] {
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend([0; 4 * (1 + 24 + 6 + 4)]);
        bytes.extend(1u32.to_le_bytes());
        bytes.extend([0; 16]);

        let file = SParticleFile::read(&bytes).unwrap();
        let group = &file.groups[0];
        assert_eq!(group.texture, "media/a.tga");
        assert_eq!(group.frames[1], [0.5, 0., 1., 1.]);
        assert!(matches!(
            &group.keys[0].shape,
            SParticleShape::Points(points) if points.as_slice() == [[2., 3., 4.]]
        ));
        assert!(SParticleFile::read(&bytes[..bytes.len() - 1]).is_err());
        bytes[count..count + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(SParticleFile::read(&bytes).is_err());
    }
}
