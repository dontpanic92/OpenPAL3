//! Serialized standard billboard emitters from the RenderWare atomic particle plugin.

use super::{ChunkHeader, ChunkType, extension::Extension, material::Texture};

#[derive(Clone, Debug, PartialEq)]
pub struct SpriteEmission {
    /// Local spawn box half-extents, sampled independently before the mount transform.
    pub spawn_half_extents: [f32; 3],
    pub batch_size: u32,
    pub burst_count: i32,
    pub burst_count_bias: i32,
    pub interval: f32,
    pub interval_bias: f32,
    pub lifetime: f32,
    pub lifetime_bias: f32,
    pub speed: f32,
    pub speed_bias: f32,
    pub direction: [f32; 3],
    pub direction_bias: [f32; 3],
    pub acceleration: [f32; 3],
}

#[derive(Clone, Debug)]
pub struct SpriteAppearance {
    pub start_size: [f32; 2],
    pub end_size: [f32; 2],
    pub start_size_bias: [f32; 2],
    pub end_size_bias: [f32; 2],
    pub colors: Vec<(f32, [u8; 4])>,
    pub blend: [u32; 2],
}

#[derive(Clone, Debug)]
pub struct SizeKey {
    pub time: f32,
    pub value: [f32; 2],
    pub bias: [f32; 2],
}

#[derive(Debug)]
pub struct AtomicSpriteEmitter {
    pub emission: SpriteEmission,
    pub appearance: SpriteAppearance,
    pub size_keys: Vec<SizeKey>,
    pub texture: Texture,
    /// `u0, u1, v0, v1`, as used by the standard particle tank.
    pub uv: [f32; 4],
}

impl AtomicSpriteEmitter {
    pub fn from_extensions(extensions: &[Extension]) -> Option<Self> {
        extensions.iter().find_map(|extension| match extension {
            Extension::UnknownPlugin(plugin) if plugin.ty == ChunkType::PLUGIN_PARTICLE => {
                Self::read(&plugin.data)
            }
            _ => None,
        })
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        let version_and_flags = word(bytes, 0)?;
        if version_and_flags != 0x0300_0001 || word(bytes, 20)? != 1 {
            return None;
        }
        let mut bytes = bytes.get(24..)?;
        // Two property-table chunks, then the particle and emitter class references.
        // Only accept the standard tank with multi-color and optional multi-size.
        let particle = chunk(&mut bytes, ChunkType(0x25))?;
        let emitter = chunk(&mut bytes, ChunkType(0x25))?;
        let particle_class = chunk(&mut bytes, ChunkType(0x25))?;
        let emitter_class = chunk(&mut bytes, ChunkType(0x25))?;
        let multi_size = match (word(emitter, 4)?, word(particle, 4)?) {
            (6, 5) => false,
            (7, 6) => true,
            _ => return None,
        };
        let (emitter_props, particle_props): (&[u32], &[u32]) = if multi_size {
            (
                &[0, 1, 2, 6, 5, 0x0100_0002, 0x0100_0005],
                &[0, 6, 2, 5, 0x0100_0002, 0x0100_0005],
            )
        } else {
            (&[0, 1, 2, 6, 5, 0x0100_0002], &[0, 6, 2, 5, 0x0100_0002])
        };
        for (table, props) in [(emitter, emitter_props), (particle, particle_props)] {
            if table.len() != 8 + props.len() * 8
                || !props
                    .iter()
                    .enumerate()
                    .all(|(i, &id)| word(table, 8 + i * 4) == Some(id))
            {
                return None;
            }
        }
        if word(particle_class, 4)? != word(particle, 0)?
            || word(emitter_class, 4)? != word(emitter, 0)?
            || word(bytes, 0x94)? != 1
        {
            return None;
        }

        let standard = bytes.get(..0x98)?;
        bytes = bytes.get(0x98..)?;
        let texture = Texture::read(&mut chunk(&mut bytes, ChunkType::TEXTURE)?).ok()?;
        let emission = SpriteEmission {
            spawn_half_extents: floats(standard, 0x20)?,
            batch_size: word(standard, 4)?,
            burst_count: word(standard, 0x34)? as i32,
            burst_count_bias: word(standard, 0x38)? as i32,
            interval: scalar(standard, 0x2c)?,
            interval_bias: scalar(standard, 0x30)?,
            lifetime: scalar(standard, 0x44)?,
            lifetime_bias: scalar(standard, 0x48)?,
            speed: scalar(standard, 0x3c)?,
            speed_bias: scalar(standard, 0x40)?,
            direction: floats(standard, 0x4c)?,
            direction_bias: floats(standard, 0x58)?,
            acceleration: floats(standard, 8)?,
        };
        let [u0, v0, u1, v1] = floats(standard, 0x74)?;
        if floats::<3>(standard, 0x14)? != [0.0; 3]
            || scalar(bytes, 0)? != 0.0
            || floats::<4>(bytes, 0x14)? != [0.0; 4]
            || floats::<4>(bytes, 0x34)? != [0.0; 4]
            || word(bytes, 0x74)? != 1
        {
            return None;
        }
        let mut colors = vec![(0.0, color(bytes, 4)?)];
        let appearance = SpriteAppearance {
            start_size: floats(bytes, 0x44)?,
            start_size_bias: floats(bytes, 0x4c)?,
            end_size: floats(bytes, 0x54)?,
            end_size_bias: floats(bytes, 0x5c)?,
            colors: Vec::new(),
            blend: [word(bytes, 0x6c)?, word(bytes, 0x70)?],
        };
        let final_color = color(bytes, 0x24)?;
        let (keys, tail) = keys(bytes.get(0x78..)?, 0x28)?;
        for key in keys {
            let t = scalar(key, 0)?;
            if !(colors.last()?.0 < t && t < 1.0)
                || scalar(key, 4)? != 0.0
                || floats::<4>(key, 0x18)? != [0.0; 4]
            {
                return None;
            }
            colors.push((t, color(key, 8)?));
        }
        colors.push((1.0, final_color));
        let mut size_keys = Vec::new();
        let tail = if multi_size {
            let (keys, tail) = self::keys(tail, 0x18)?;
            for key in keys {
                let t = scalar(key, 0)?;
                if !(size_keys.last().map_or(0.0, |key: &SizeKey| key.time) < t && t < 1.0)
                    || scalar(key, 4)? != 0.0
                {
                    return None;
                }
                size_keys.push(SizeKey {
                    time: t,
                    value: floats(key, 8)?,
                    bias: floats(key, 0x10)?,
                });
            }
            tail
        } else {
            tail
        };
        tail.is_empty().then_some(Self {
            emission,
            appearance: SpriteAppearance {
                colors,
                ..appearance
            },
            size_keys,
            texture,
            uv: [u0, u1, v0, v1],
        })
    }
}

fn chunk<'a>(bytes: &mut &'a [u8], ty: ChunkType) -> Option<&'a [u8]> {
    let header = ChunkHeader::read(bytes).ok()?;
    if header.ty != ty {
        return None;
    }
    let (body, tail) = bytes.split_at_checked(header.length as usize)?;
    *bytes = tail;
    Some(body)
}

fn keys(bytes: &[u8], stride: usize) -> Option<(std::slice::ChunksExact<'_, u8>, &[u8])> {
    let count = word(bytes, 0)? as usize;
    let (body, tail) = bytes
        .get(4..)?
        .split_at_checked(count.checked_mul(stride)?)?;
    Some((body.chunks_exact(stride), tail))
}

fn word(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn scalar(bytes: &[u8], offset: usize) -> Option<f32> {
    let value = f32::from_bits(word(bytes, offset)?);
    value.is_finite().then_some(value)
}

fn floats<const N: usize>(bytes: &[u8], offset: usize) -> Option<[f32; N]> {
    let mut values = [0.0; N];
    for (i, value) in values.iter_mut().enumerate() {
        *value = scalar(bytes, offset + i * 4)?;
    }
    Some(values)
}

fn color(bytes: &[u8], offset: usize) -> Option<[u8; 4]> {
    Some(floats(bytes, offset)?.map(|channel| channel as u8))
}

#[cfg(all(test, feature = "pal5"))]
mod tests {
    use std::{fs, path::PathBuf};

    use super::*;

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH with a loose retail installation"]
    fn reads_standard_emitters_on_installed_waterfall_atomics() {
        let path = PathBuf::from(std::env::var_os("PAL5_ASSET_PATH").unwrap())
            .join("Model")
            .join("BuildingP5")
            .join("ZhuangShi")
            .join("zs_pubu_C.dff");
        let clumps = crate::rwbs::read_dff(&fs::read(path).unwrap()).unwrap();
        let emitters: Vec<_> = clumps
            .iter()
            .flat_map(|clump| &clump.atomics)
            .filter_map(|atomic| {
                Some((
                    atomic.frame,
                    AtomicSpriteEmitter::from_extensions(&atomic.extensions)?,
                ))
            })
            .collect();
        assert_eq!(
            emitters.iter().map(|(frame, _)| *frame).collect::<Vec<_>>(),
            [2, 3, 4]
        );
        let mist = &emitters[2].1;
        assert_eq!(mist.texture.name, "zs_fxsmoke_A");
        assert_eq!(mist.uv, [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(mist.appearance.blend, [2, 2]);
        assert_eq!(
            mist.appearance.colors,
            [
                (0.0, [255, 255, 255, 51]),
                (0.1, [255, 255, 255, 51]),
                (1.0, [255, 255, 255, 0])
            ]
        );
        assert_eq!(mist.size_keys[0].value, [70.0; 2]);
        assert_eq!(mist.emission.burst_count, 5);
        assert_eq!(mist.emission.acceleration[1], -300.0);
    }
}
