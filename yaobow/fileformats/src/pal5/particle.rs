//! Sprite references and standard emitter properties in PAL5 `Config/Particle.tb`.

use super::uvlist::{UvFrame, UvListFile};
pub use crate::rwbs::particle::{SpriteAppearance, SpriteEmission};

const HEADER_SIZE: usize = 16;
const ENTRY_SIZE: usize = 12;

pub struct ParticleTable<'a> {
    records: &'a [u8],
    directory: &'a [u8],
}

impl<'a> ParticleTable<'a> {
    pub fn read(bytes: &'a [u8]) -> Option<Self> {
        let header = bytes.get(..HEADER_SIZE)?;
        if &header[..4] != b"PRT\0" || &header[8..12] != b"104\0" {
            return None;
        }
        let count = u16::from_le_bytes(header[4..6].try_into().ok()?) as usize;
        let end = HEADER_SIZE.checked_add(word(header, 12)? as usize)?;
        Some(Self {
            records: bytes.get(..end)?,
            directory: bytes.get(end..end.checked_add(count * ENTRY_SIZE)?)?,
        })
    }

    pub fn sprite_frames<'uv>(&self, id: u32, uvlist: &'uv UvListFile) -> Option<&'uv [UvFrame]> {
        let record = self.sprite_record(id)?;
        // The particle stores the runtime sprite ID; UvListFile uses zero-based keys.
        let key = word(record, 8)?.checked_sub(1)?;
        Some(&uvlist.entries.get(&key)?.frames)
    }

    pub fn sprite_randomizes_atlas(&self, id: u32) -> Option<bool> {
        match word(self.sprite_record(id)?, 0x258)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    pub fn sprite_birth_rotation(&self, id: u32) -> Option<[f32; 2]> {
        let record = self.sprite_record(id)?;
        let start = f32::from_bits(word(record, 0xa0)?);
        let bias = f32::from_bits(word(record, 0xa4)?);
        // The supported profile keeps its sampled angle for the whole particle.
        (start.is_finite()
            && bias.is_finite()
            && bias >= 0.0
            && word(record, 0xa8)? == 0
            && word(record, 0xac)? == 0)
            .then_some([start, bias])
    }

    pub fn sprite_emission(&self, id: u32) -> Option<SpriteEmission> {
        let record = self.sprite_record(id)?;
        let scalar = |offset| word(record, offset).map(f32::from_bits);
        let vector = |offset| Some([scalar(offset)?, scalar(offset + 4)?, scalar(offset + 8)?]);

        // The native standard emitter consumes the block at 0x24; its biases
        // are symmetric amplitudes, not pairs of minimum and maximum values.
        Some(SpriteEmission {
            spawn_half_extents: vector(0x24)?,
            batch_size: word(record, 0x30)?,
            burst_count: word(record, 0x34)? as i32,
            burst_count_bias: word(record, 0x38)? as i32,
            interval: scalar(0x3c)?,
            interval_bias: scalar(0x40)?,
            lifetime: scalar(0x44)?,
            lifetime_bias: scalar(0x48)?,
            speed: scalar(0x4c)?,
            speed_bias: scalar(0x50)?,
            direction: vector(0x54)?,
            direction_bias: vector(0x60)?,
            acceleration: vector(0x6c)?,
        })
    }

    pub fn sprite_appearance(&self, id: u32) -> Option<SpriteAppearance> {
        let record = self.sprite_record(id)?;
        // The standard billboard profile owns per-particle size and RGBA;
        // other sprite classes (including strips) use different properties.
        if word(record, 0x0c)? != 0
            || word(record, 0x100)? != 1
            || word(record, 0x13c)? != u32::MAX
            || word(record, 0x250)? != 0
        {
            return None;
        }
        let scalar = |offset| word(record, offset).map(f32::from_bits);
        let pair = |offset| Some([scalar(offset)?, scalar(offset + 4)?]);
        let key_count = word(record, 0x150)? as usize;
        if !(3..=8).contains(&key_count) {
            return None;
        }
        let mut colors = Vec::with_capacity(key_count);
        for i in 0..key_count {
            let key = 0x150 + i * 0x10;
            let time = scalar(key + 4)?;
            // This profile has no randomized key times or color values.
            if !time.is_finite()
                || !(0.0..=1.0).contains(&time)
                || colors.last().is_some_and(|(prev, _)| time <= *prev)
                || word(record, key + 8)? != 0
                || word(record, key + 16)? != 0
            {
                return None;
            }
            colors.push((time, word(record, key + 12)?.to_le_bytes()));
        }
        Some(SpriteAppearance {
            start_size: pair(0x80)?,
            end_size: pair(0x88)?,
            start_size_bias: pair(0x90)?,
            end_size_bias: pair(0x98)?,
            colors,
            blend: [word(record, 0x18)?, word(record, 0x1c)?],
        })
    }

    fn sprite_record(&self, id: u32) -> Option<&[u8]> {
        let record = self.record(id)?;
        (word(record, 4)? == 0).then_some(record)
    }

    fn record(&self, id: u32) -> Option<&[u8]> {
        let entry = self
            .directory
            .chunks_exact(ENTRY_SIZE)
            .find(|entry| word(entry, 8) == Some(id))?;
        let start = word(entry, 0)? as usize;
        let len = word(entry, 4)? as usize;
        if start < HEADER_SIZE || len < 12 {
            return None;
        }
        self.records.get(start..start.checked_add(len)?)
    }
}

fn word(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_sprite_by_directory_id_without_reading_past_record() {
        let mut bytes = b"PRT\0\x01\0\x2a\0\x31\x30\x34\0".to_vec();
        for word in [12u32, 0, 0, 1, 16, 12, 42] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        let mut uvlist = UvListFile::default();
        uvlist.entries.insert(
            0,
            super::super::uvlist::UvListEntry {
                frames: vec![UvFrame {
                    u0: 0.0,
                    u1: 1.0,
                    v0: 0.0,
                    v1: 1.0,
                    atlas: "splash".into(),
                }],
            },
        );
        let particles = ParticleTable::read(&bytes).unwrap();
        assert_eq!(
            particles.sprite_frames(42, &uvlist).unwrap()[0].atlas,
            "splash"
        );
        assert!(particles.sprite_frames(41, &uvlist).is_none());
        assert!(particles.sprite_emission(42).is_none());
        assert!(particles.sprite_appearance(42).is_none());
        bytes[32..36].copy_from_slice(&13u32.to_le_bytes());
        let particles = ParticleTable::read(&bytes).unwrap();
        assert!(particles.sprite_frames(42, &uvlist).is_none());
    }
}
