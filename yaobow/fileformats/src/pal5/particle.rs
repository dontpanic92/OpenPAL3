//! Sprite references and standard emitter properties in PAL5 `Config/Particle.tb`.

use super::uvlist::{UvFrame, UvListFile};
pub use crate::rwbs::particle::{SpriteAppearance, SpriteEmission};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum SpriteEmitterShape {
    #[default]
    Standard,
    Sphere {
        radius: f32,
        radius_gap: f32,
        use_sphere_emission: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpriteRotation {
    pub start: f32,
    pub start_bias: f32,
    pub end: f32,
    pub end_bias: f32,
}

impl SpriteRotation {
    /// Mirrors retail PAL5/PAL5Q's `RpPrtStdEmitterPrt2DRotate` gate (`1e-6` float equality).
    /// When false, retail uses constant `cRotate2d = start` and ignores `start_bias`.
    pub fn is_dynamic(self) -> bool {
        let approx_eq = |a: f32, b: f32| {
            let d = a - b;
            d < 1e-6 && d > -1e-6
        };
        !(approx_eq(self.end, self.start) && approx_eq(self.end_bias, self.start_bias))
    }
}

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

    pub fn sprite_emitter_shape(&self, id: u32) -> Option<SpriteEmitterShape> {
        let record = self.sprite_record(id)?;
        match word(record, 4)? {
            0 => Some(SpriteEmitterShape::Standard),
            2 => {
                let radius = f32::from_bits(word(record, 0xd4)?);
                let radius_gap = f32::from_bits(word(record, 0xd8)?);
                let use_sphere_emission = match *record.get(0xdc)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                (radius.is_finite() && radius_gap.is_finite()).then_some(
                    SpriteEmitterShape::Sphere {
                        radius,
                        radius_gap,
                        use_sphere_emission,
                    },
                )
            }
            _ => None,
        }
    }

    pub fn sprite_rotation(&self, id: u32) -> Option<SpriteRotation> {
        let record = self.sprite_record(id)?;
        let start = f32::from_bits(word(record, 0xa0)?);
        let start_bias = f32::from_bits(word(record, 0xa4)?);
        let end = f32::from_bits(word(record, 0xa8)?);
        let end_bias = f32::from_bits(word(record, 0xac)?);
        (start.is_finite() && start_bias.is_finite() && end.is_finite() && end_bias.is_finite())
            .then_some(SpriteRotation {
                start,
                start_bias,
                end,
                end_bias,
            })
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
        // Retail `word[0x04]` selects the RenderWare emitter shape:
        // 0 = standard box, 2 = RpPrtAdv sphere (`0x1000008`).
        // 1 = circle and 3 = external `.rws` spline pointlist (`0x1000006`) remain unsupported.
        matches!(word(record, 4)?, 0 | 2).then_some(record)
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

    #[test]
    fn sprite_rotation_reads_all_four_fields_and_classifies_dynamic_gate() {
        let make_table = |rot: [f32; 4]| {
            let record_len = 0xb0u32;
            let mut record = vec![0u8; record_len as usize];
            for (i, v) in rot.iter().enumerate() {
                record[0xa0 + i * 4..0xa4 + i * 4].copy_from_slice(&v.to_le_bytes());
            }
            let mut bytes = b"PRT\0\x01\0\x2a\0\x31\x30\x34\0".to_vec();
            bytes.extend_from_slice(&record_len.to_le_bytes());
            bytes.extend_from_slice(&record);
            for word in [16u32, record_len, 12] {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            bytes
        };

        // Matches shipped PAL5/PAL5Q record #12: (0.0, 0.5, 0.5, 2.5)
        let bytes = make_table([0.0, 0.5, 0.5, 2.5]);
        let table = ParticleTable::read(&bytes).unwrap();
        let rot = table.sprite_rotation(12).unwrap();
        assert_eq!(
            rot,
            SpriteRotation {
                start: 0.0,
                start_bias: 0.5,
                end: 0.5,
                end_bias: 2.5,
            }
        );
        assert!(rot.is_dynamic());

        // Equal start/end and equal biases (even nonzero) stay static per retail 0x65daf0.
        let bytes_static = make_table([1.25, 0.5, 1.25, 0.5]);
        let rot_static = ParticleTable::read(&bytes_static)
            .unwrap()
            .sprite_rotation(12)
            .unwrap();
        assert!(!rot_static.is_dynamic());

        // Negative biases remain valid (retail idiv yields non-negative remainder).
        let bytes_neg = make_table([0.0, -0.5, 1.0, -0.25]);
        let rot_neg = ParticleTable::read(&bytes_neg)
            .unwrap()
            .sprite_rotation(12)
            .unwrap();
        assert!(rot_neg.is_dynamic());
        assert_eq!(rot_neg.start_bias, -0.5);
        assert_eq!(rot_neg.end_bias, -0.25);

        // Non-finite values are rejected.
        let bytes_nan = make_table([0.0, f32::NAN, 1.0, 0.0]);
        assert!(
            ParticleTable::read(&bytes_nan)
                .unwrap()
                .sprite_rotation(12)
                .is_none()
        );
    }

    #[test]
    fn sprite_emitter_shape_parses_standard_and_sphere_and_rejects_type_3() {
        let make_record = |emitter_type: u32, radius: f32, radius_gap: f32, use_sphere: u8| {
            let record_len = 0xe4u32;
            let mut record = vec![0u8; record_len as usize];
            record[4..8].copy_from_slice(&emitter_type.to_le_bytes());
            record[0xd4..0xd8].copy_from_slice(&radius.to_le_bytes());
            record[0xd8..0xdc].copy_from_slice(&radius_gap.to_le_bytes());
            record[0xdc] = use_sphere;
            let mut bytes = b"PRT\0\x01\0\x2a\0\x31\x30\x34\0".to_vec();
            bytes.extend_from_slice(&record_len.to_le_bytes());
            bytes.extend_from_slice(&record);
            for word in [16u32, record_len, 3] {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            bytes
        };

        let std_bytes = make_record(0, 0.0, 0.0, 0);
        assert_eq!(
            ParticleTable::read(&std_bytes)
                .unwrap()
                .sprite_emitter_shape(3),
            Some(SpriteEmitterShape::Standard)
        );

        // Matches shipped PAL5/PAL5Q record #3: type 2, radius=8.0, radius_gap=1.0, use_sphere=1.
        let sph_bytes = make_record(2, 8.0, 1.0, 1);
        assert_eq!(
            ParticleTable::read(&sph_bytes)
                .unwrap()
                .sprite_emitter_shape(3),
            Some(SpriteEmitterShape::Sphere {
                radius: 8.0,
                radius_gap: 1.0,
                use_sphere_emission: true,
            })
        );

        // Invalid boolean byte or non-finite floats are rejected.
        let bad_flag = make_record(2, 8.0, 1.0, 2);
        assert!(
            ParticleTable::read(&bad_flag)
                .unwrap()
                .sprite_emitter_shape(3)
                .is_none()
        );
        let bad_nan = make_record(2, f32::NAN, 1.0, 1);
        assert!(
            ParticleTable::read(&bad_nan)
                .unwrap()
                .sprite_emitter_shape(3)
                .is_none()
        );

        // Type 3 (`.rws` spline pointlist) remains rejected.
        let type3 = make_record(3, 8.0, 1.0, 1);
        assert!(
            ParticleTable::read(&type3)
                .unwrap()
                .sprite_emitter_shape(3)
                .is_none()
        );
    }
}
