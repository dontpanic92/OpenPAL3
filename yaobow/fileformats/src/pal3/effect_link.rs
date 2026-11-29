use std::io::{self, ErrorKind};

const RECORD_SIZE: usize = 60;
const RECORD_COUNT: usize = 384;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectStage {
    pub effect_id: i32,
    /// Native positioning switches; their precedence is resolved by the host.
    pub position_flags: [u8; 4],
    pub position: [f32; 3],
    pub start_time: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectLink {
    pub action_id: u32,
    pub stages: [EffectStage; 2],
    pub effect_time: f32,
}

pub struct EffectLinks {
    records: Vec<EffectLink>,
}

impl EffectLinks {
    /// Native 0x508e30 reads exactly 0x5a00 bytes into the effect cache.
    /// There is no header; IDs of zero denote unused records.
    pub fn read(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() != RECORD_SIZE * RECORD_COUNT {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "Invalid PAL3 effect linker table size",
            ));
        }
        let records = bytes
            .chunks_exact(RECORD_SIZE)
            .map(|record| {
                let integer =
                    |offset| i32::from_le_bytes(record[offset..offset + 4].try_into().unwrap());
                let float =
                    |offset| f32::from_le_bytes(record[offset..offset + 4].try_into().unwrap());
                let stage = |offset| EffectStage {
                    effect_id: integer(offset),
                    position_flags: record[offset + 4..offset + 8].try_into().unwrap(),
                    position: std::array::from_fn(|i| float(offset + 8 + 4 * i)),
                    start_time: float(offset + 20),
                };
                EffectLink {
                    action_id: integer(0) as u32,
                    stages: [stage(4), stage(32)],
                    effect_time: float(28),
                }
            })
            .collect();
        Ok(Self { records })
    }

    /// Native 0x508880 chooses the first matching record, not the last.
    /// Unlike its allocation fallback, unknown actions remain explicit errors.
    pub fn get(&self, action_id: u32) -> Option<&EffectLink> {
        if action_id == 0 {
            return None;
        }
        self.records
            .iter()
            .find(|record| record.action_id == action_id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &EffectLink> {
        self.records.iter().filter(|record| record.action_id != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linker_preserves_two_stages_and_first_duplicate_without_inventing_missing_effects() {
        let mut bytes = vec![0; RECORD_COUNT * RECORD_SIZE];
        bytes[..4].copy_from_slice(&207u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&338i32.to_le_bytes());
        bytes[8..12].copy_from_slice(&[0, 0, 0, 1]);
        bytes[12..16].copy_from_slice(&1.5f32.to_le_bytes());
        bytes[24..28].copy_from_slice(&0.25f32.to_le_bytes());
        bytes[28..32].copy_from_slice(&2.0f32.to_le_bytes());
        bytes[32..36].copy_from_slice(&379i32.to_le_bytes());
        bytes[36..40].copy_from_slice(&[1, 0, 0, 0]);
        bytes[40..44].copy_from_slice(&(-3.0f32).to_le_bytes());
        bytes[52..56].copy_from_slice(&0.75f32.to_le_bytes());
        bytes[60..64].copy_from_slice(&207u32.to_le_bytes());
        let links = EffectLinks::read(&bytes).unwrap();
        let link = links.get(207).unwrap();
        assert_eq!(link.effect_time, 2.0);
        assert_eq!(
            link.stages[0],
            EffectStage {
                effect_id: 338,
                position_flags: [0, 0, 0, 1],
                position: [1.5, 0.0, 0.0],
                start_time: 0.25,
            }
        );
        assert_eq!(
            link.stages[1],
            EffectStage {
                effect_id: 379,
                position_flags: [1, 0, 0, 0],
                position: [-3.0, 0.0, 0.0],
                start_time: 0.75,
            }
        );
        assert!(links.get(0).is_none());
        assert!(links.get(215).is_none());
        assert!(EffectLinks::read(&bytes[..bytes.len() - 1]).is_err());
        bytes.push(0);
        assert!(EffectLinks::read(&bytes).is_err());
    }
}
