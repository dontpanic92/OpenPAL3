const HEADER_SIZE: usize = 16;
const INDEX_ENTRY_SIZE: usize = 12;

pub fn indexed_record(table: &[u8], id: u32) -> Option<&[u8]> {
    indexed_record_at(table, id, 0)
}

fn indexed_record_at(table: &[u8], id: u32, bias: usize) -> Option<&[u8]> {
    if !table.starts_with(b"SED\0") {
        return None;
    }

    let count = u16::from_le_bytes(table.get(4..6)?.try_into().ok()?) as usize;
    let index = HEADER_SIZE.checked_add(word(table, 12)? as usize)?;
    let end = index.checked_add(count * INDEX_ENTRY_SIZE)?;
    let entry = table
        .get(index..end)?
        .chunks_exact(INDEX_ENTRY_SIZE)
        .find(|entry| word(entry, 8) == Some(id))?;
    let offset = (word(entry, 0)? as usize).checked_add(bias)?;
    let end = offset.checked_add(word(entry, 4)? as usize)?;
    table
        .get(HEADER_SIZE..index)?
        .get(offset.checked_sub(HEADER_SIZE)?..end.checked_sub(HEADER_SIZE)?)
}

#[derive(Debug)]
pub struct ModelEffectChild {
    pub model_id: u16,
    pub socket: u8,
    pub offset: [f32; 3],
    pub duration: f32,
    pub repeat_interval: f32,
    pub hold_scale: bool,
    pub additive_blend: bool,
    pub hold_translation: bool,
    pub start: ModelEffectKey,
    pub intermediate: Vec<ModelEffectKey>,
    pub end: ModelEffectKey,
}

#[derive(Debug)]
pub struct ModelEffectKey {
    pub time: f32,
    pub argb: u32,
    pub scale: [f32; 3],
    pub rotation: [f32; 3],
    pub translation: [f32; 3],
}

/// Read v114 type-3 effects composed solely of model children, such as the PAL5Q title ships.
pub fn indexed_model_effect(table: &[u8], id: u32) -> Option<Vec<ModelEffectChild>> {
    const CHILD_SIZE: usize = 0xd8;
    const KEY_SIZE: usize = 0x30;

    if table.get(8..12)? != b"114\0" {
        return None;
    }

    // The native sequential reader skips the table's initial four-byte word.
    // The index offsets used by indexed_record do not include that advance.
    let record = indexed_record_at(table, id, 4)?;
    if word(record, 0)? != 3 || word(record, 4)? != 0x128 || word(record, 0x14)? != 0 {
        return None;
    }
    let count = word(record, 0x0c)? as usize;
    let mut remaining = record.get(0x28..)?;
    if count > remaining.len() / CHILD_SIZE {
        return None;
    }
    let mut children = Vec::with_capacity(count);
    for _ in 0..count {
        let (child, following) = remaining.split_at_checked(CHILD_SIZE)?;
        if word(child, 4)? != 1 {
            return None;
        }
        let key_bytes = (word(child, 0x38)? as usize).checked_mul(KEY_SIZE)?;
        let (keys, following) = following.split_at_checked(key_bytes)?;
        children.push(ModelEffectChild {
            model_id: u16::from_le_bytes(child.get(..2)?.try_into().ok()?),
            socket: *child.get(0x2c)?,
            offset: effect_vec3(child, 0x0c)?,
            duration: f32::from_bits(word(child, 0x18)?),
            repeat_interval: f32::from_bits(word(child, 0x34)?),
            hold_scale: word(child, 0x40)? != 0,
            additive_blend: word(child, 0x48)? != 0,
            hold_translation: word(child, 0xb0)? != 0,
            start: model_effect_key(child.get(0x4c..)?)?,
            intermediate: keys
                .chunks_exact(KEY_SIZE)
                .map(model_effect_key)
                .collect::<Option<_>>()?,
            end: model_effect_key(child.get(0x7c..)?)?,
        });
        remaining = following;
    }
    remaining.is_empty().then_some(children)
}

fn model_effect_key(bytes: &[u8]) -> Option<ModelEffectKey> {
    Some(ModelEffectKey {
        time: f32::from_bits(word(bytes, 0)?),
        argb: word(bytes, 4)?,
        scale: effect_vec3(bytes, 8)?,
        rotation: effect_vec3(bytes, 0x14)?,
        translation: effect_vec3(bytes, 0x20)?,
    })
}

fn effect_vec3(bytes: &[u8], offset: usize) -> Option<[f32; 3]> {
    Some([
        f32::from_bits(word(bytes, offset)?),
        f32::from_bits(word(bytes, offset + 4)?),
        f32::from_bits(word(bytes, offset + 8)?),
    ])
}

fn word(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Vec<u8> {
        let mut bytes = b"SED\0\x02\0\x2a\0\x31\x31\x34\0\x08\0\0\0".to_vec();
        bytes.extend_from_slice(b"ABCD1234");
        for word in [16u32, 4, 17, 20, 4, 42] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn resolves_sparse_ids_including_the_last_index_entry() {
        let table = table();
        assert_eq!(indexed_record(&table, 17), Some(b"ABCD".as_slice()));
        assert_eq!(indexed_record(&table, 42), Some(b"1234".as_slice()));
        assert_eq!(indexed_record(&table, 41), None);
    }

    #[test]
    fn rejects_truncated_indexes_and_records_that_overlap_them() {
        let mut table = table();
        assert_eq!(indexed_record(&table[..table.len() - 1], 17), None);
        table[40..44].copy_from_slice(&5u32.to_le_bytes());
        assert_eq!(indexed_record(&table, 42), None);
    }

    #[test]
    fn model_effect_reads_each_key_block_before_the_next_child() {
        let mut bytes = b"SED\0\x01\0\0\0\x31\x31\x34\0".to_vec();
        let size = 0x28usize + 2 * 0xd8 + 0x30;
        bytes.extend_from_slice(&((size + 4) as u32).to_le_bytes());
        bytes.resize(20 + size, 0);
        let child = 20 + 0x28;
        let key = child + 0xd8;
        for (offset, value) in [
            (20, 3),
            (24, 0x128),
            (32, 2),
            (child, 13580),
            (child + 4, 1),
            (child + 0x38, 1),
            (key, 1.5f32.to_bits()),
            (key + 4, 0x28ffffff),
            (key + 0x30, 13570),
            (key + 0x34, 1),
        ] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        for value in [16, size as u32, 3922] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }

        let children = indexed_model_effect(&bytes, 3922).unwrap();
        assert_eq!(children[0].model_id, 13580);
        assert_eq!(children[0].intermediate[0].time, 1.5);
        assert_eq!(children[0].intermediate[0].argb, 0x28ffffff);
        assert_eq!(children[1].model_id, 13570);
        bytes[child + 0x38] = 2;
        assert!(indexed_model_effect(&bytes, 3922).is_none());
    }

    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH with a local PAL5Q installation"]
    fn installed_prequel_ship_effects() {
        let root = std::env::var_os("PAL5Q_ASSET_PATH").expect("PAL5Q_ASSET_PATH");
        let table = std::fs::read(
            std::path::Path::new(&root)
                .join("Config")
                .join("SETable.tb"),
        )
        .expect("installed Prequel effect table");
        for (id, models, socket) in [
            (3921, &[13570][..], b'1'),
            (3922, &[13580][..], b'1'),
            (3942, &[13588, 13589, 13590][..], b'3'),
            (3943, &[13591, 13592][..], b'3'),
            (3944, &[13593, 13594][..], b'3'),
            (3945, &[13595, 13596][..], b'3'),
        ] {
            let children =
                indexed_model_effect(&table, id).unwrap_or_else(|| panic!("effect {id}"));
            assert_eq!(
                children
                    .iter()
                    .map(|child| child.model_id)
                    .collect::<Vec<_>>(),
                models
            );
            assert!(children.iter().all(|child| child.socket == socket));
            for child in &children {
                assert_eq!(child.hold_translation, id >= 3942);
                assert_eq!(child.hold_scale, child.model_id >= 13590);
                assert_eq!(child.additive_blend, id == 3921);
            }
            let wake = &children[0];
            if id == 3922 {
                assert_eq!(wake.duration, 3.5);
                assert_eq!(wake.repeat_interval, 1.0);
                assert_eq!(wake.intermediate.len(), 1);
                assert_eq!(wake.intermediate[0].argb, 0x28ffffff);
                assert_eq!(wake.intermediate[0].rotation, [0.0, 0.0, -90.0]);
            } else {
                assert!(children.iter().all(|child| child.intermediate.is_empty()));
            }
        }
    }
}
