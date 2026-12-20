use binrw::{binread, binrw};

use crate::utils::SizedString;

#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct AmfFile {
    header: SizedString,
    count: u32,

    #[br(count = count)]
    data: Vec<AmfEvent>,
}

impl AmfFile {
    pub fn get_event(&self, name: &str) -> Option<&AmfEvent> {
        self.data.iter().find(|d| d.get_name().as_str() == name)
    }

    pub fn events(&self) -> &Vec<AmfEvent> {
        &self.data
    }
}

#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct AmfEvent {
    model_name: [u8; 0x3c],
    unknown_cd: u32,
    action_name: [u8; 0x3c],
    unknown_cd2: u32,
    event_name: [u8; 0x3c],
    unknown_cd3: u32,
    tick: f32,
    unknown: u32,
    unknown_rest: [u8; 0x84],
}

impl AmfEvent {
    pub fn get_name(&self) -> String {
        let mut name = String::new();
        for c in self.event_name.iter() {
            if *c == 0 {
                break;
            }

            name.push(*c as char);
        }
        name
    }

    pub fn get_tick(&self) -> f32 {
        self.tick
    }
}

#[binread]
#[br(little, magic = b"\xb3\x3f\x32\x01")]
pub struct AmdFile {
    #[br(temp)]
    count: u32,
    #[br(count = count)]
    entries: Vec<AmdEntry>,
}

#[binread]
#[br(little)]
struct AmdEntry {
    name: SizedString,
    #[br(temp)]
    count: u32,
    #[br(count = count)]
    properties: Vec<(SizedString, SizedString)>,
}

impl AmdFile {
    pub fn effect(&self, cue: &str) -> Option<(String, String)> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.name.data() == cue.as_bytes())?;
        let property = |name: &[u8]| {
            entry
                .properties
                .iter()
                .find(|(key, _)| key.data() == name)
                .and_then(|(_, value)| value.to_string().ok())
        };
        let effect = property(b"ef").filter(|effect| !effect.is_empty())?;
        Some((effect, property(b"bind").unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use binrw::BinRead;

    #[test]
    fn amd_reads_effect_descriptors_and_rejects_truncated_records() {
        let mut fixture = b"\xb3\x3f\x32\x01\x02\0\0\0".to_vec();
        for (name, key, value) in [("ef2", "ef", "effect-name"), ("ef3", "bind", "hook")] {
            fixture.extend((name.len() as u32).to_le_bytes());
            fixture.extend(name.as_bytes());
            fixture.extend(1u32.to_le_bytes());
            for value in [key, value] {
                fixture.extend((value.len() as u32).to_le_bytes());
                fixture.extend(value.as_bytes());
            }
        }
        let data = AmdFile::read(&mut std::io::Cursor::new(&fixture)).unwrap();
        assert_eq!(
            data.effect("ef2"),
            Some(("effect-name".into(), String::new()))
        );
        assert_eq!(data.effect("ef3"), None);
        assert!(AmdFile::read(&mut std::io::Cursor::new(&fixture[..fixture.len() - 1])).is_err());
    }
}
