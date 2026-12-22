use std::io::Cursor;

use binrw::{BinRead, NullString, binread};

#[binread]
#[br(little, magic = 0x87654321u32)]
#[derive(Debug)]
struct RoleBinHeader {
    version: u32,
    item_count: u32,
    group_count: u32,
    #[br(pad_before = 8)]
    directory_offset: u32,
}

#[derive(Debug)]
pub struct RoleBinFile {
    header: RoleBinHeader,
    pub items: Vec<AssetItem>,
}

const DIRECTORY_ENTRY_SIZE: usize = 12;

#[derive(BinRead)]
#[br(little)]
struct RoleDirectoryEntry {
    model_id: u32,
    offset: u32,
    size: u32,
}

#[binread]
#[br(little)]
pub struct RoleAnimation {
    pub id: i32,
    /// Zero loops indefinitely; positive values count full plays.
    #[br(pad_before = 28)]
    pub repeat_count: u32,
    #[br(pad_before = 4)]
    pub path: NullString,
}

impl RoleBinFile {
    pub fn read(bytes: &[u8]) -> binrw::BinResult<Self> {
        let mut reader = Cursor::new(bytes);
        let header = RoleBinHeader::read(&mut reader)?;
        let directory_start = header.directory_offset as usize;
        let invalid = || binrw::Error::AssertFail {
            pos: u64::from(header.directory_offset),
            message: "Invalid role model directory".into(),
        };
        let mut items = Vec::new();
        if header.version >= 105 && header.item_count != 0 {
            let data_start = reader.position() as usize;
            let directory_size = (header.item_count as usize)
                .checked_mul(DIRECTORY_ENTRY_SIZE)
                .ok_or_else(invalid)?;
            let directory = bytes
                .get(directory_start..)
                .and_then(|tail| tail.get(..directory_size))
                .ok_or_else(invalid)?;
            let mut reader = Cursor::new(directory);
            for _ in 0..header.item_count {
                let entry = RoleDirectoryEntry::read(&mut reader)?;
                let start = entry.offset as usize;
                let end = start.checked_add(entry.size as usize).ok_or_else(invalid)?;
                if start < data_start || end > directory_start {
                    return Err(invalid());
                }
                let item = AssetItem::read(&mut Cursor::new(&bytes[start..end]))?;
                if item.id != entry.model_id {
                    return Err(invalid());
                }
                items.push(item);
            }
        }
        Ok(Self { header, items })
    }

    pub fn read_animation_groups(
        &self,
        bytes: &[u8],
    ) -> binrw::BinResult<Vec<(u32, Vec<RoleAnimation>)>> {
        let RoleBinHeader {
            item_count,
            group_count,
            directory_offset,
            ..
        } = self.header;
        let invalid = || binrw::Error::AssertFail {
            pos: u64::from(directory_offset),
            message: "Invalid role animation directory".into(),
        };
        let start = (item_count as usize)
            .checked_mul(DIRECTORY_ENTRY_SIZE)
            .and_then(|size| (directory_offset as usize).checked_add(size))
            .ok_or_else(invalid)?;
        // The directory lists model records first, then animation groups,
        // keyed by the exact model ID rather than by the clip's path.
        let mut directory = Cursor::new(bytes.get(start..).ok_or_else(invalid)?);
        (0..group_count)
            .map(|_| {
                let entry = RoleDirectoryEntry::read(&mut directory)?;
                let start = entry.offset as usize;
                let end = start.checked_add(entry.size as usize).ok_or_else(invalid)?;
                let mut group = Cursor::new(bytes.get(start..end).ok_or_else(invalid)?);
                let count = u32::read_le(&mut group)?;
                let clips = (0..count)
                    .map(|_| RoleAnimation::read(&mut group))
                    .collect::<binrw::BinResult<Vec<_>>>()?;
                Ok((entry.model_id, clips))
            })
            .collect()
    }
}

#[binread]
#[br(little)]
#[derive(Debug)]
pub struct RoleAttachment {
    pub mount: u32,
    pub resource_id: u32,
    /// Child animation ID for model attachments; a negative value disables autoplay.
    pub animation_id: i32,
    pub kind: u32,
    pub offset: [f32; 3],
}

#[binread]
#[br(little)]
#[derive(Debug)]
pub struct AssetItem {
    pub id: u32,
    pub unknown: [u32; 17],
    pub unknown_f32: [f32; 2],
    #[br(temp)]
    attachment_count: u32,

    #[br(count = attachment_count)]
    pub attachments: Vec<RoleAttachment>,

    pub file_path: NullString,
    pub folder_folder: NullString,
    pub empty_string: NullString,
    pub uv_animation_path: NullString,
}

impl AssetItem {
    pub fn has_uv_animation(&self) -> bool {
        self.unknown[9] == 1
    }

    /// PAL5/PAL5Q's clump setup checks the words at record offsets 0x08 and 0x18.
    pub fn uses_pal5_clump_pipeline(&self) -> bool {
        self.unknown[1] == 1 || self.unknown[5] == 1
    }

    pub fn autoplays_attached_model(&self) -> bool {
        self.uses_pal5_clump_pipeline() && self.unknown[7] == 1
    }
}

#[cfg(test)]
mod tests {
    use super::RoleBinFile;

    #[test]
    fn clump_pipeline_reads_either_role_word_and_requires_exactly_one() {
        use binrw::BinRead;
        for (first, second, expected) in [(1u32, 0u32, true), (0, 1, true), (2, 3, false)] {
            let mut record = [0; 88];
            record[8..12].copy_from_slice(&first.to_le_bytes());
            record[24..28].copy_from_slice(&second.to_le_bytes());
            let item = super::AssetItem::read(&mut std::io::Cursor::new(record)).unwrap();
            assert_eq!(item.uses_pal5_clump_pipeline(), expected);
        }
    }

    #[test]
    fn reads_models_with_and_without_attachments_in_directory_order() {
        let mut bytes = Vec::new();
        for value in [0x8765_4321u32, 105, 2, 0, 0, 5000, 0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let mut entries = Vec::new();
        for (id, attachments, paths) in [
            (3587u32, 1u32, &b"falls.dff\0scenery\\\0\0falls.uva\0"[..]),
            (3588, 0, &b"rock.dff\0scenery\\\0\0\0"[..]),
        ] {
            let start = bytes.len() as u32;
            bytes.extend_from_slice(&id.to_le_bytes());
            bytes.extend_from_slice(&[0; 19 * 4]);
            if attachments != 0 {
                bytes[start as usize + 0x28] = 1;
            }
            bytes.extend_from_slice(&attachments.to_le_bytes());
            if attachments != 0 {
                for word in [u32::from(b'1'), 2616, u32::MAX, 2, 0, 0, 0] {
                    bytes.extend_from_slice(&word.to_le_bytes());
                }
            }
            bytes.extend_from_slice(paths);
            entries.push([id, start, bytes.len() as u32 - start]);
        }
        let directory = bytes.len() as u32;
        bytes[24..28].copy_from_slice(&directory.to_le_bytes());
        for entry in entries.iter().rev() {
            for word in entry {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
        }
        let role = RoleBinFile::read(&bytes).unwrap();
        assert_eq!(role.items[0].file_path.to_string(), "rock.dff");
        assert!(!role.items[0].has_uv_animation());
        assert!(role.items[0].attachments.is_empty());
        assert_eq!(role.items[1].file_path.to_string(), "falls.dff");
        assert!(role.items[1].has_uv_animation());
        assert_eq!(role.items[1].uv_animation_path.to_string(), "falls.uva");
        let [spray] = role.items[1].attachments.as_slice() else {
            panic!("expected one waterfall attachment");
        };
        assert_eq!((spray.mount, spray.resource_id, spray.kind), (49, 2616, 2));
        assert_eq!(spray.animation_id, -1);

        // A short directory record must not read the missing terminator
        // from the next model, even though it exists in the same file.
        let size = directory as usize + 20;
        bytes[size..size + 4].copy_from_slice(&(entries[0][2] - 1).to_le_bytes());
        assert!(RoleBinFile::read(&bytes).is_err());
    }

    #[test]
    fn reads_clip_ids_before_their_paths_using_the_model_directory() {
        let mut bytes = Vec::new();
        for value in [0x8765_4321u32, 105, 0, 1, 0, 5000, 0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let group = bytes.len() as u32;
        bytes.extend_from_slice(&2u32.to_le_bytes());
        for (id, repeats, path) in [
            (202i32, 0u32, &b"itemP5\\maque\\fei.anm\0"[..]),
            (204, 3, b"itemP5\\maque\\niutou.anm\0"),
        ] {
            bytes.extend_from_slice(&id.to_le_bytes());
            bytes.extend_from_slice(&[0; 28]);
            bytes.extend_from_slice(&repeats.to_le_bytes());
            bytes.extend_from_slice(&[0xff; 4]);
            bytes.extend_from_slice(path);
        }
        bytes.extend_from_slice(&[0; 12]);
        let directory = bytes.len() as u32;
        bytes[24..28].copy_from_slice(&directory.to_le_bytes());
        for value in [6506u32, group, directory - group] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let role = RoleBinFile::read(&bytes).unwrap();
        let groups = role.read_animation_groups(&bytes).unwrap();
        let (model_id, clips) = &groups[0];
        assert_eq!(*model_id, 6506);
        assert_eq!(clips[0].id, 202);
        assert_eq!(clips[0].repeat_count, 0);
        assert_eq!(clips[0].path.to_string(), "itemP5\\maque\\fei.anm");
        assert_eq!(clips[1].id, 204);
        assert_eq!(clips[1].repeat_count, 3);
        assert!(
            role.read_animation_groups(&bytes[..bytes.len() - 1])
                .is_err()
        );
    }
}
