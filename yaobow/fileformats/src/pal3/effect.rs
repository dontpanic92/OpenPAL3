use std::io::{self, ErrorKind};

const PACKED_SIZE: usize = 0x2c047;
const UNPACKED_SIZE: usize = 0x8ddce0;
const TEMPLATE_SIZE: usize = 0x118;
const TEMPLATE_COUNT: usize = 1324;
const TEMPLATE_BYTES: usize = 0x5a820;
const EFFECT_SIZE: usize = 0x3e44;
const EFFECT_COUNT: usize = 560;
const PAL3A_TEMPLATE_COUNT: usize = 2048;
const PAL3A_TEMPLATE_BYTES: usize = PAL3A_TEMPLATE_COUNT * TEMPLATE_SIZE; // 0x8c000
const PAL3A_EFFECT_COUNT: usize = 1024;
const PAL3A_EFFECT_BYTES: usize = PAL3A_EFFECT_COUNT * EFFECT_SIZE; // 0xf91000
const PAL3A_UNPACKED_SIZE: usize = PAL3A_TEMPLATE_BYTES + PAL3A_EFFECT_BYTES; // 0x101d000
const TRACK_SIZE: usize = 124;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectKind {
    Particle,
    SParticle,
    Quad,
    Action,
    Camera,
    Time,
    Cylinder,
    Model,
    Callback,
    Grid,
    Explosive,
    Meteor,
    Audio,
    Shock,
    Bink,
    Quake,
    Unknown(u32),
}

impl EffectKind {
    fn from_native(value: u32) -> Self {
        match value {
            0xf3669c0c => Self::Particle,
            // PAL3A registers "S-Particle" separately from "particle" at 0x4bcf93.
            0x8438975e => Self::SParticle,
            0x71756164 => Self::Quad,
            0x993b8f14 => Self::Action,
            0x2947377a => Self::Camera,
            0x74696d65 => Self::Time,
            0x725e9cda => Self::Cylinder,
            0x43fb6563 => Self::Model,
            0x7ad15de0 => Self::Callback,
            0x67726964 => Self::Grid,
            0xf8038d1f => Self::Explosive,
            0x4cdda041 => Self::Meteor,
            0x6cf7f204 => Self::Audio,
            0x346f181e => Self::Shock,
            0x62696e6b => Self::Bink,
            0x20e32b7e => Self::Quake,
            other => Self::Unknown(other),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectTemplate {
    pub id: u32,
    pub kind: EffectKind,
    pub name: String,
    pub audio_prefix: Option<String>,
    /// Inline native resource path for Particle/Quad/Cylinder/Shock; other kinds stay opaque.
    pub resource_name: Option<String>,
    /// Object-specific serialized properties. Never follow stored native pointers.
    pub properties: [u32; 28],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectTrack {
    /// The original virtual track-ingestion call receives this 124-byte packet.
    /// Float/integer interpretation and timing depend on the object's kind.
    pub words: [u32; 31],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectObject {
    pub template_id: u32,
    pub tracks: Vec<EffectTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectDefinition {
    pub objects: Vec<EffectObject>,
}

pub struct EffectCatalog {
    templates: Vec<EffectTemplate>,
    effects: Vec<EffectDefinition>,
}

impl EffectCatalog {
    pub fn is_pal3a(&self) -> bool {
        self.effects.len() == PAL3A_EFFECT_COUNT
    }

    /// Native 0x4ce110 unpacks only the first 0x2c047 bytes. The shipped file
    /// contains unrelated serialized scratch after that compressed stream.
    pub fn read(bytes: &[u8]) -> io::Result<Self> {
        let packed = bytes.get(..PACKED_SIZE).ok_or_else(invalid)?;
        let unpacked = decompress_exact(packed, UNPACKED_SIZE)?;
        Self::from_unpacked_with_layout(&unpacked, TEMPLATE_BYTES, TEMPLATE_COUNT, EFFECT_COUNT)
    }

    /// PAL3A native `0x4bd19c..0x4bd2f8`: 4-byte LE unpacked-size prefix (`0x101d000`),
    /// followed by LZO-compressed stream unpacking into `0x8c000` bytes (2048 templates)
    /// and `0xf91000` bytes (1024 effects).
    pub fn read_pal3a(bytes: &[u8]) -> io::Result<Self> {
        let header = bytes.get(..4).ok_or_else(invalid)?;
        let unpacked_size = u32::from_le_bytes(header.try_into().unwrap()) as usize;
        if unpacked_size != PAL3A_UNPACKED_SIZE {
            return Err(invalid());
        }
        let packed = &bytes[4..];
        if packed.is_empty() {
            return Err(invalid());
        }
        let unpacked = decompress_exact(packed, PAL3A_UNPACKED_SIZE)?;
        Self::from_unpacked_with_layout(
            &unpacked,
            PAL3A_TEMPLATE_BYTES,
            PAL3A_TEMPLATE_COUNT,
            PAL3A_EFFECT_COUNT,
        )
    }

    fn from_unpacked_with_layout(
        bytes: &[u8],
        template_bytes: usize,
        template_count: usize,
        effect_count: usize,
    ) -> io::Result<Self> {
        if bytes.len() != template_bytes + effect_count * EFFECT_SIZE {
            return Err(invalid());
        }
        let mut templates = Vec::with_capacity(template_count);
        for record in bytes[..template_bytes].chunks_exact(TEMPLATE_SIZE) {
            if record[0xd4] == 0 {
                continue;
            }
            let name = &record[4..36];
            let end = name
                .iter()
                .position(|&value| value == 0)
                .unwrap_or(name.len());
            let kind = EffectKind::from_native(integer(record, 0));
            let resource = if matches!(
                kind,
                EffectKind::Audio
                    | EffectKind::Particle
                    | EffectKind::SParticle
                    | EffectKind::Quad
                    | EffectKind::Cylinder
                    | EffectKind::Shock
                    | EffectKind::Explosive
                    | EffectKind::Grid
                    | EffectKind::Meteor
                    | EffectKind::Model
                    | EffectKind::Bink
            ) {
                let prefix = &record[40..168];
                let end = prefix
                    .iter()
                    .position(|&value| value == 0)
                    .unwrap_or(prefix.len());
                Some(crate::utils::to_gbk_string(&prefix[..end]).map_err(|_| invalid())?)
            } else {
                None
            };
            let (audio_prefix, resource_name) = if kind == EffectKind::Audio {
                (resource, None)
            } else {
                (None, resource)
            };
            templates.push(EffectTemplate {
                id: integer(record, 36),
                kind,
                name: crate::utils::to_gbk_string(&name[..end]).map_err(|_| invalid())?,
                audio_prefix,
                resource_name,
                properties: std::array::from_fn(|index| integer(record, 168 + index * 4)),
            });
        }
        let mut effects = Vec::with_capacity(effect_count);
        for record in bytes[template_bytes..].chunks_exact(EFFECT_SIZE) {
            let count = integer(record, 0) as i32;
            if !(0..=16).contains(&count) {
                return Err(invalid());
            }
            let mut objects = Vec::with_capacity(count as usize);
            for index in 0..count as usize {
                let mut tracks = Vec::new();
                for slot in 0..8 {
                    let offset = 68 + (index * 8 + slot) * TRACK_SIZE;
                    let track = &record[offset..offset + TRACK_SIZE];
                    if track[88] != 0 {
                        tracks.push(EffectTrack {
                            words: std::array::from_fn(|word| integer(track, word * 4)),
                        });
                    }
                }
                objects.push(EffectObject {
                    template_id: integer(record, 4 + index * 4),
                    tracks,
                });
            }
            effects.push(EffectDefinition { objects });
        }
        Ok(Self { templates, effects })
    }

    #[cfg(test)]
    fn from_unpacked(bytes: &[u8]) -> io::Result<Self> {
        Self::from_unpacked_with_layout(bytes, TEMPLATE_BYTES, TEMPLATE_COUNT, EFFECT_COUNT)
    }

    /// Original 0x4ce000 scans active templates in serialized order.
    pub fn template(&self, id: u32) -> Option<&EffectTemplate> {
        self.templates.iter().find(|template| template.id == id)
    }

    pub fn templates(&self) -> impl Iterator<Item = &EffectTemplate> {
        self.templates.iter()
    }

    pub fn effect(&self, id: i32) -> Option<&EffectDefinition> {
        self.effects.get(usize::try_from(id).ok()?)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn decompress_exact(packed: &[u8], expected_size: usize) -> io::Result<Vec<u8>> {
    let lzo = minilzo_rs::LZO::init()
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error.to_string()))?;
    // This dependency returns the allocated buffer, not the decoded length.
    // A one-byte-smaller output must overrun to establish the native size.
    if !matches!(
        lzo.decompress_safe(packed, expected_size - 1),
        Err(minilzo_rs::Error::OutputOverrun)
    ) {
        return Err(invalid());
    }
    lzo.decompress_safe(packed, expected_size)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error.to_string()))
}

#[cfg(target_arch = "wasm32")]
fn decompress_exact(packed: &[u8], expected_size: usize) -> io::Result<Vec<u8>> {
    let mut output = vec![0; expected_size];
    let actual = lzokay::decompress::decompress(packed, &mut output)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error.to_string()))?;
    if actual != expected_size {
        return Err(invalid());
    }
    Ok(output)
}

fn integer(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "Invalid PAL3 visual effect catalog")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_templates_and_sparse_tracks_preserve_native_order_and_payloads() {
        let mut bytes = vec![0; UNPACKED_SIZE];
        for index in [0, 1] {
            let record = &mut bytes[index * TEMPLATE_SIZE..(index + 1) * TEMPLATE_SIZE];
            record[..4].copy_from_slice(&0x7ad15de0u32.to_le_bytes());
            record[4..8].copy_from_slice(b"test");
            record[36..40].copy_from_slice(&42u32.to_le_bytes());
            record[0xd4] = u8::from(index == 1);
        }
        let effect = &mut bytes[TEMPLATE_BYTES..TEMPLATE_BYTES + EFFECT_SIZE];
        effect[..4].copy_from_slice(&2u32.to_le_bytes());
        for index in 0..2 {
            effect[4 + index * 4..8 + index * 4].copy_from_slice(&42u32.to_le_bytes());
        }
        for slot in [0, 3] {
            let track = &mut effect[68 + slot * TRACK_SIZE..68 + (slot + 1) * TRACK_SIZE];
            track[..4].copy_from_slice(&(175.0f32 + slot as f32).to_le_bytes());
            track[88] = 1;
        }
        let catalog = EffectCatalog::from_unpacked(&bytes).unwrap();
        assert_eq!(catalog.templates().count(), 1);
        assert_eq!(catalog.template(42).unwrap().kind, EffectKind::Callback);
        let effect = catalog.effect(0).unwrap();
        assert_eq!(effect.objects.len(), 2);
        assert_eq!(effect.objects[0].tracks.len(), 2);
        assert_eq!(effect.objects[0].tracks[1].words[0], 178.0f32.to_bits());
        assert!(effect.objects[1].tracks.is_empty());
        assert!(catalog.effect(-1).is_none());
        assert!(catalog.effect(EFFECT_COUNT as i32).is_none());
    }

    #[test]
    fn malformed_stream_sizes_and_object_counts_reject_without_unbounded_allocations() {
        assert!(EffectCatalog::read(&[]).is_err());
        assert!(EffectCatalog::read(&vec![0; PACKED_SIZE]).is_err());
        let mut bytes = vec![0; UNPACKED_SIZE];
        assert!(EffectCatalog::from_unpacked(&bytes[..bytes.len() - 1]).is_err());
        for count in [-1i32, 17, i32::MAX] {
            bytes[TEMPLATE_BYTES..TEMPLATE_BYTES + 4].copy_from_slice(&count.to_le_bytes());
            assert!(EffectCatalog::from_unpacked(&bytes).is_err());
        }
    }

    #[test]
    fn resource_paths_and_audio_prefixes_are_typed_without_decoding_other_kind_bytes() {
        let mut bytes = vec![0; UNPACKED_SIZE];
        for (index, (kind, resource)) in [
            (
                0xf3669c0cu32,
                b"effect\\gbParticle\\xiangyan.par".as_slice(),
            ),
            (0x71756164, b"effect\\dongdongbo.tga".as_slice()),
            (0x6cf7f204, b"wd".as_slice()),
            (0x12345678, [0xffu8; 128].as_slice()),
        ]
        .into_iter()
        .enumerate()
        {
            let record = &mut bytes[index * TEMPLATE_SIZE..(index + 1) * TEMPLATE_SIZE];
            record[..4].copy_from_slice(&kind.to_le_bytes());
            record[36..40].copy_from_slice(&(index as u32).to_le_bytes());
            record[40..40 + resource.len()].copy_from_slice(resource);
            record[212] = 1;
        }
        let catalog = EffectCatalog::from_unpacked(&bytes).unwrap();
        assert_eq!(
            catalog.template(0).unwrap().resource_name.as_deref(),
            Some("effect\\gbParticle\\xiangyan.par")
        );
        assert_eq!(
            catalog.template(1).unwrap().resource_name.as_deref(),
            Some("effect\\dongdongbo.tga")
        );
        assert_eq!(
            catalog.template(2).unwrap().audio_prefix.as_deref(),
            Some("wd")
        );
        assert_eq!(catalog.template(2).unwrap().resource_name, None);
        assert_eq!(catalog.template(3).unwrap().resource_name, None);
        assert_eq!(catalog.template(3).unwrap().audio_prefix, None);
    }
}
