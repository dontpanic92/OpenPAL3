use std::io::Cursor;

use binrw::{BinRead, NullString, binread, binrw};

#[binrw]
#[brw(little, magic = 0x87654321u32)]
#[derive(Debug)]
pub struct RoleBinFile {
    pub version: u32,
    pub item_count: u32,
    pub header_padding: [u32; 4],

    // version < 105 is not supported
    #[br(if(version >= 105), count = item_count)]
    pub items: Vec<AssetItem>,
}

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
    #[br(pad_before = 36)]
    pub path: NullString,
}

impl RoleBinFile {
    pub fn read_animation_groups(
        &self,
        bytes: &[u8],
    ) -> binrw::BinResult<Vec<(u32, Vec<RoleAnimation>)>> {
        let [group_count, _, _, directory_offset] = self.header_padding;
        let invalid = || binrw::Error::AssertFail {
            pos: u64::from(directory_offset),
            message: "Invalid role animation directory".into(),
        };
        let start = (self.item_count as usize)
            .checked_mul(12)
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

#[binrw]
#[brw(little)]
#[derive(Debug)]
pub struct AssetItem {
    pub id: u32,
    pub unknown: [u32; 17],
    pub unknown_f32: [f32; 3],

    pub file_path: NullString,
    pub folder_folder: NullString,
    pub empty_string: NullString,
    pub empty_string2: NullString,
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use binrw::BinRead;

    use super::RoleBinFile;

    #[test]
    fn skips_v105_header_padding_before_assets() {
        let mut bytes = Vec::new();
        for value in [0x8765_4321u32, 105, 1, 337, 0, 5000, 0x799cc] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&1u32.to_le_bytes());
        for value in [0u32; 17] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for value in [1.0f32, 0.0, 0.0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(b"NpcP5\\JYF\\JYF.dff\0");
        bytes.extend_from_slice(b"NpcP5\\JYF\\\0\0\0");

        let file = RoleBinFile::read(&mut Cursor::new(bytes)).expect("role index parses");

        assert_eq!(file.header_padding, [337, 0, 5000, 0x799cc]);
        assert_eq!(file.items.len(), 1);
        assert_eq!(file.items[0].id, 1);
        assert_eq!(file.items[0].file_path.to_string(), "NpcP5\\JYF\\JYF.dff");
    }

    #[test]
    fn reads_clip_ids_before_their_paths_using_the_model_directory() {
        let mut bytes = Vec::new();
        for value in [0x8765_4321u32, 105, 0, 1, 0, 5000, 0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let group = bytes.len() as u32;
        bytes.extend_from_slice(&2u32.to_le_bytes());
        for (id, path) in [
            (202i32, &b"itemP5\\maque\\fei.anm\0"[..]),
            (204, b"itemP5\\maque\\niutou.anm\0"),
        ] {
            bytes.extend_from_slice(&id.to_le_bytes());
            bytes.extend_from_slice(&[0; 36]);
            bytes.extend_from_slice(path);
        }
        bytes.extend_from_slice(&[0; 12]);
        let directory = bytes.len() as u32;
        bytes[24..28].copy_from_slice(&directory.to_le_bytes());
        for value in [6506u32, group, directory - group] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let role = RoleBinFile::read(&mut Cursor::new(&bytes)).unwrap();
        let groups = role.read_animation_groups(&bytes).unwrap();
        let (model_id, clips) = &groups[0];
        assert_eq!(*model_id, 6506);
        assert_eq!(clips[0].id, 202);
        assert_eq!(clips[0].path.to_string(), "itemP5\\maque\\fei.anm");
        assert_eq!(clips[1].id, 204);
        assert!(
            role.read_animation_groups(&bytes[..bytes.len() - 1])
                .is_err()
        );
    }
}
