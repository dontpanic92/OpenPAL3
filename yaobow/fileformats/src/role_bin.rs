use binrw::{NullString, binrw};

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
}
