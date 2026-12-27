use std::io::{Cursor, Read, Seek, SeekFrom};

use anyhow::ensure;
use binrw::BinRead;
use common::read_ext::ReadExt;
use serde::Serialize;

use crate::{
    rwbs::{ChunkHeader, ChunkType, Vec3f, clump::Clump, frame::Frame, geometry::Geometry},
    utils::SizedString,
};

#[derive(Debug, BinRead, Serialize, Default)]
#[brw(little)]
pub struct EvfFile {
    pub count: u32,

    #[br(count = count)]
    pub events: Vec<EvfEvent>,
}

#[derive(Debug, BinRead, Serialize)]
#[brw(little)]
pub struct EvfEvent {
    pub name: SizedString,
    pub unknown: u32,
    pub event_class: u32,
    pub unknown3: SizedString,
    pub function: EvfFunctionInfo,

    pub vertex_count: u32,

    #[br(count = vertex_count)]
    pub vertices: Vec<EvfTrigger>,

    pub unknown4: u32,
    pub unknown5: u32,
    #[br(args(matches!(event_class, 0..=2 | 4)))]
    pub chunk: EvfClump,
}

impl EvfEvent {
    pub fn ignores_static_walls(&self) -> bool {
        self.event_class == 3
    }

    pub fn is_script_trigger(&self) -> bool {
        self.event_class == 1
    }

    pub fn camera_occluder(&self) -> anyhow::Result<Option<EvfAtomicMesh>> {
        if self.event_class == 4 {
            self.atomic_mesh().map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn movement_mesh(&self) -> anyhow::Result<Option<EvfAtomicMesh>> {
        if !matches!(self.event_class, 0..=2) {
            return Ok(None);
        }
        self.atomic_mesh().map(Some)
    }

    pub fn placement_blocker_mesh(&self) -> anyhow::Result<Option<EvfAtomicMesh>> {
        if self.event_class == 1 {
            self.atomic_mesh().map(Some)
        } else {
            Ok(None)
        }
    }

    fn atomic_mesh(&self) -> anyhow::Result<EvfAtomicMesh> {
        let mut reader = Cursor::new(self.chunk.mesh_payload.as_slice());
        ensure!(
            self.chunk.header.ty == ChunkType::CLUMP,
            "expected EVF clump"
        );
        let header = ChunkHeader::read(&mut reader)?;
        ensure!(
            header.ty == ChunkType::STRUCT && header.length == 12,
            "expected EVF clump struct"
        );
        ensure!(reader.read_u32_le()? == 1, "expected one EVF atomic");
        ensure!(
            reader.read_u32_le()? == 0 && reader.read_u32_le()? == 0,
            "unexpected EVF light or camera"
        );
        ensure!(
            ChunkHeader::read(&mut reader)?.ty == ChunkType::FRAME_LIST,
            "missing EVF frame list"
        );
        let frames = Clump::read_frame_list(&mut reader)?;
        ensure!(
            ChunkHeader::read(&mut reader)?.ty == ChunkType::GEOMETRY_LIST,
            "missing EVF geometry list"
        );
        let geometries = Clump::read_geometry_list(&mut reader)?;
        ensure!(
            ChunkHeader::read(&mut reader)?.ty == ChunkType::ATOMIC,
            "missing EVF atomic"
        );
        let header = ChunkHeader::read(&mut reader)?;
        ensure!(
            header.ty == ChunkType::STRUCT && header.length == 16,
            "expected EVF atomic struct"
        );
        let frame = reader.read_u32_le()? as usize;
        let geometry = reader.read_u32_le()? as usize;
        reader.read_u32_le()?;
        reader.read_u32_le()?;
        ensure!(frame < frames.len(), "invalid EVF atomic frame");
        let geometry = geometries
            .into_iter()
            .nth(geometry)
            .ok_or_else(|| anyhow::anyhow!("invalid EVF atomic geometry"))?;
        Ok(EvfAtomicMesh {
            frames,
            frame,
            geometry,
        })
    }
}

pub struct EvfAtomicMesh {
    pub frames: Vec<Frame>,
    pub frame: usize,
    pub geometry: Geometry,
}

#[derive(Debug, BinRead, Serialize)]
#[brw(little)]
pub struct EvfFunctionInfo {
    pub unknown: u32,
    pub unknown2: u32,
    pub scene: SizedString,
    pub block: SizedString,
    pub function: SizedString,
}

#[derive(Debug, BinRead, Serialize)]
#[brw(little)]
pub struct EvfTrigger {
    pub center: Vec3f,
    pub half_size: Vec3f,
    pub max: Vec3f,
    pub min: Vec3f,
    pub unknown: Vec3f,
    pub unknown2: Vec3f,
    pub unknown3: u32,
    pub unknown4: u32,
}

#[derive(Debug, Serialize)]
pub struct EvfClump {
    pub header: ChunkHeader,
    #[serde(skip)]
    mesh_payload: Vec<u8>,
}

impl BinRead for EvfClump {
    type Args<'a> = (bool,);

    fn read_options<R: Read + Seek>(
        reader: &mut R,
        endian: binrw::Endian,
        (keep_mesh_payload,): Self::Args<'_>,
    ) -> binrw::prelude::BinResult<Self> {
        let header = ChunkHeader::read_options(reader, endian, ())?;

        let payload_start = reader.stream_position()?;
        let payload_len = evf_clump_payload_len(reader, &header).map_err(|error| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{error:#}"))
        })?;
        let mesh_payload = if keep_mesh_payload {
            reader.seek(SeekFrom::Start(payload_start))?;
            let mut payload = Vec::new();
            Read::take(reader, payload_len).read_to_end(&mut payload)?;
            if payload.len() as u64 != payload_len {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
            }
            payload
        } else {
            Vec::new()
        };

        Ok(Self {
            header,
            mesh_payload,
        })
    }
}

fn evf_clump_payload_len(
    reader: &mut (impl Read + Seek),
    clump: &ChunkHeader,
) -> anyhow::Result<u64> {
    let start = reader.stream_position()?;
    let end = start + u64::from(clump.length);
    ensure!(clump.ty == ChunkType::CLUMP, "expected EVF clump");
    for kind in [
        ChunkType::STRUCT,
        ChunkType::FRAME_LIST,
        ChunkType::GEOMETRY_LIST,
    ] {
        let child = ChunkHeader::read(reader)?;
        ensure!(child.ty == kind, "unexpected EVF clump child");
        let child_end = reader.stream_position()? + u64::from(child.length);
        ensure!(child_end <= end, "EVF clump child exceeds its boundary");
        reader.seek(SeekFrom::Start(child_end))?;
    }

    let atomic = ChunkHeader::read(reader)?;
    let atomic_end = reader.stream_position()? + u64::from(atomic.length);
    ensure!(
        atomic.ty == ChunkType::ATOMIC && atomic_end <= end,
        "invalid EVF atomic"
    );
    let data = ChunkHeader::read(reader)?;
    ensure!(
        data.ty == ChunkType::STRUCT && data.length == 16,
        "invalid EVF atomic struct"
    );
    reader.seek(SeekFrom::Current(16))?;
    let extension = ChunkHeader::read(reader)?;
    ensure!(
        extension.ty == ChunkType::EXTENSION
            && reader.stream_position()? + u64::from(extension.length) == atomic_end,
        "invalid EVF atomic extension"
    );

    // EVF atomics store plugin headers but omit their declared payloads.
    let mut remaining = extension.length;
    let mut omitted = 0u64;
    while remaining > 0 {
        ensure!(remaining >= 12, "short EVF atomic plugin header");
        let plugin = ChunkHeader::read(reader)?;
        ensure!(
            matches!(plugin.ty.0, 0x2101..=0x2104) && plugin.length <= remaining - 12,
            "invalid EVF atomic plugin"
        );
        remaining -= 12 + plugin.length;
        omitted += u64::from(plugin.length);
    }
    let extension = ChunkHeader::read(reader)?;
    let physical_end = reader.stream_position()?;
    ensure!(
        extension.ty == ChunkType::EXTENSION
            && extension.length == 0
            && physical_end + omitted == end,
        "invalid EVF clump extension"
    );
    Ok(physical_end - start)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    #[ignore = "requires unpacked original PAL4 scene data; set PAL4_ASSET_ROOT"]
    fn original_subscene_evf_records_allow_variable_omitted_plugin_lengths() {
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let scenes = root.join("gamedata").join("scenedata").join("scenedata");
        for (scene, block, count) in [
            ("Q05", "N06", 2),
            ("Q03", "SN07", 3),
            ("Q02", "N08a", 2),
            ("Q13", "N041", 2),
        ] {
            let bytes =
                std::fs::read(scenes.join(scene).join(block).join(format!("{block}.evf"))).unwrap();
            let mut reader = Cursor::new(bytes.as_slice());
            let events = EvfFile::read(&mut reader).unwrap();
            assert_eq!(events.events.len(), count, "{scene}/{block}");
            assert_eq!(reader.position() as usize, bytes.len(), "{scene}/{block}");
            assert!(events.events.iter().all(EvfEvent::is_script_trigger));
        }
    }

    #[test]
    #[ignore = "requires unpacked original PAL4 scene data; set PAL4_ASSET_ROOT"]
    fn original_camera_occluders_keep_the_mesh_and_atomic_frame() {
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let scenes = root.join("gamedata").join("scenedata").join("scenedata");
        for (scene, block, count) in [("Q01", "Q01", 2), ("Q05", "Q05", 10)] {
            let file =
                std::fs::File::open(scenes.join(scene).join(block).join(format!("{block}.evf")))
                    .unwrap();
            let events = EvfFile::read(&mut std::io::BufReader::new(file)).unwrap();
            let mut found = 0;
            for event in events.events {
                let Some(mesh) = event.camera_occluder().unwrap() else {
                    continue;
                };
                found += 1;
                assert_eq!(mesh.frame, 1);
                assert_eq!(mesh.frames[mesh.frame].parent, 0);
                let vertices = mesh.geometry.morph_targets[0].vertices.as_ref().unwrap();
                assert_eq!(vertices.len(), event.vertex_count as usize);
                assert!(mesh.geometry.triangles.iter().all(|triangle| {
                    triangle
                        .index
                        .iter()
                        .all(|&index| usize::from(index) < vertices.len())
                }));
                if event.name.to_string().unwrap() == "camWall" {
                    assert_eq!((vertices.len(), mesh.geometry.triangles.len()), (46, 88));
                }
            }
            assert_eq!(found, count);
        }
    }

    #[test]
    fn movement_script_triggers_exclude_non_script_collision_classes() {
        for (event_class, vertex_count, expected) in [
            (0u32, 4, false),
            (1, 6, true),
            (2, 4, false),
            (3, 4, false),
            (4, 8, false),
            (5, 8, false),
        ] {
            let mut record = vec![0; 40 + vertex_count * 80 + 8];
            record[8..12].copy_from_slice(&event_class.to_le_bytes());
            record[36..40].copy_from_slice(&(vertex_count as u32).to_le_bytes());
            for (kind, len) in [
                (0x10u32, 136u32),
                (0x1, 12),
                (0xe, 0),
                (0x1a, 0),
                (0x14, 64),
                (0x1, 16),
                (0x3, 24),
                (0x2101, 12),
                (0x3, 0),
            ] {
                for field in [kind, len, 0] {
                    record.extend_from_slice(&field.to_le_bytes());
                }
                if kind == 1 {
                    record.resize(record.len() + len as usize, 0);
                }
            }
            let mut reader = Cursor::new(record.as_slice());
            let event = EvfEvent::read(&mut reader).unwrap();
            assert_eq!(reader.position() as usize, record.len());
            assert_eq!(event.is_script_trigger(), expected);
            if event_class == 4 {
                assert!(event.camera_occluder().is_err());
            } else {
                assert!(event.camera_occluder().unwrap().is_none());
            }
        }
    }
}
