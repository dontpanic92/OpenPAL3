const HEADER_SIZE: usize = 16;
const INDEX_ENTRY_SIZE: usize = 12;

pub fn indexed_record(table: &[u8], id: u32) -> Option<&[u8]> {
    indexed_record_at(table, id, 0)
}

pub struct TitleComposite {
    pub duration: f32,
    pub model_effects: Vec<u32>,
    pub camera_role: u32,
    pub camera_clip: i32,
    pub flashes: Vec<(f32, u32)>,
    pub button_open: Option<f32>,
    pub lens_cues: Vec<TitleLensCue>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitleLensCue {
    pub time: f32,
    pub multiplier: f32,
}

pub struct StartupComposite {
    pub duration: f32,
    pub flash_delay: f32,
    pub flash_id: u32,
}

struct CompositeRows<'a> {
    duration: f32,
    effects: &'a [u8],
    camera: &'a [u8],
    flashes: &'a [u8],
    commands: &'a [u8],
}

fn indexed_composite_rows(table: &[u8], id: u32) -> Option<CompositeRows<'_>> {
    if table.get(8..12)? != b"114\0" {
        return None;
    }
    let record = indexed_record(table, id)?.get(4..)?;
    if word(record, 0)? != 7 {
        return None;
    }
    let duration = f32::from_bits(word(record, 4)?);
    if !duration.is_finite() || duration <= 0.0 {
        return None;
    }
    let (effects, remaining) = counted_rows(record.get(16..)?, 16)?;
    let (camera, remaining) = counted_rows(remaining, 16)?;
    let (flashes, remaining) = counted_rows(remaining, 24)?;
    let (commands, tail) = counted_rows(remaining, 24)?;
    tail.is_empty().then_some(CompositeRows {
        duration,
        effects,
        camera,
        flashes,
        commands,
    })
}

fn flash_cue(row: &[u8], duration: f32) -> Option<(f32, u32)> {
    let delay = f32::from_bits(word(row, 20)?);
    (word(row, 0)? == 2 && (0.0..duration).contains(&delay)).then_some((delay, word(row, 4)?))
}

/// Read a v114 type-7 startup record with a single flash and no other children.
pub fn indexed_startup_composite(table: &[u8], id: u32) -> Option<StartupComposite> {
    let rows = indexed_composite_rows(table, id)?;
    if !rows.effects.is_empty()
        || !rows.camera.is_empty()
        || rows.flashes.len() != 24
        || !rows.commands.is_empty()
    {
        return None;
    }
    let (flash_delay, flash_id) = flash_cue(rows.flashes, rows.duration)?;
    Some(StartupComposite {
        duration: rows.duration,
        flash_delay,
        flash_id,
    })
}

/// Read v114 type-7 title records with one camera and a list of flash cues.
pub fn indexed_title_composite(table: &[u8], id: u32) -> Option<TitleComposite> {
    let CompositeRows {
        duration,
        effects,
        camera,
        flashes,
        commands,
    } = indexed_composite_rows(table, id)?;
    let model_effects = effects
        .chunks_exact(16)
        .filter(|row| word(row, 4) == Some(3))
        .map(|row| word(row, 0))
        .collect::<Option<_>>()?;
    if camera.len() != 16 || word(camera, 8)? != 3 {
        return None;
    }
    let flashes = flashes
        .chunks_exact(24)
        .map(|row| flash_cue(row, duration))
        .collect::<Option<Vec<_>>>()?;
    let mut button_open = None;
    let mut lens_cues = Vec::new();
    for row in commands.chunks_exact(24) {
        // Type 9 with argument 0 opens the root; argument 1 takes a different path.
        let command = (word(row, 0)?, word(row, 4)?);
        if command == (9, 0) {
            let delay = f32::from_bits(word(row, 20)?);
            if !(0.0..duration).contains(&delay) || button_open.replace(delay).is_some() {
                return None;
            }
        } else if matches!(command, (14, 0 | 1)) {
            let time = f32::from_bits(word(row, 20)?);
            let multiplier = if command.1 == 0 {
                1.0
            } else {
                let percent = word(row, 8)? as i32;
                // Title cues are immediate; nonzero ramp lengths use a different clock.
                if percent <= 0 || word(row, 12)? != 0 {
                    return None;
                }
                percent as f32 / 100.0
            };
            if !(0.0..duration).contains(&time) {
                return None;
            }
            lens_cues.push(TitleLensCue { time, multiplier });
        }
    }
    lens_cues.sort_by(|a, b| a.time.total_cmp(&b.time));
    (!flashes.is_empty()).then_some(TitleComposite {
        duration,
        model_effects,
        camera_role: word(camera, 0)?,
        camera_clip: i32::try_from(word(camera, 4)?).ok()?,
        flashes,
        button_open,
        lens_cues,
    })
}

fn counted_rows(bytes: &[u8], row_size: usize) -> Option<(&[u8], &[u8])> {
    let size = (word(bytes, 0)? as usize).checked_mul(row_size)?;
    bytes.get(4..)?.split_at_checked(size)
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
    pub start_delay: f32,
    pub duration: f32,
    pub repeat_interval: f32,
    pub hold_scale: bool,
    pub additive_blend: bool,
    pub hold_translation: bool,
    pub start: ModelEffectKey,
    pub intermediate: Vec<ModelEffectKey>,
    pub end: ModelEffectKey,
}

impl ModelEffectChild {
    pub fn keys(&self) -> impl Iterator<Item = &ModelEffectKey> {
        std::iter::once(&self.start)
            .chain(&self.intermediate)
            .chain(std::iter::once(&self.end))
    }

    pub fn key_segment(&self, age: f32) -> (&ModelEffectKey, &ModelEffectKey, f32) {
        let mut from = &self.start;
        for to in self.keys().skip(1) {
            if age < to.time {
                let t = ((age - from.time) / (to.time - from.time)).clamp(0., 1.);
                return (from, to, t);
            }
            from = to;
        }
        (from, from, 0.)
    }

    pub fn color_at(&self, age: f32) -> [u8; 4] {
        let (from, to, t) = self.key_segment(age);
        let rgba = |key: &ModelEffectKey| {
            let [a, r, g, b] = key.argb.to_be_bytes();
            [r, g, b, a].map(f32::from)
        };
        let (from, to) = (rgba(from), rgba(to));
        std::array::from_fn(|i| (from[i] + (to[i] - from[i]) * t) as u8)
    }
}

#[derive(Debug)]
pub struct ModelEffectKey {
    pub time: f32,
    pub argb: u32,
    pub scale: [f32; 3],
    pub rotation: [f32; 3],
    pub translation: [f32; 3],
}

pub fn indexed_model_effect(table: &[u8], id: u32) -> Option<Vec<ModelEffectChild>> {
    indexed_model_effect_record(table, id).map(|effect| effect.children)
}

pub struct ModelEffectRecord {
    pub duration: f32,
    pub children: Vec<ModelEffectChild>,
}

/// Read v114 type-3 effects composed solely of model children, such as the PAL5Q title ships.
pub fn indexed_model_effect_record(table: &[u8], id: u32) -> Option<ModelEffectRecord> {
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
    let duration = f32::from_bits(word(record, 8)?);
    if !duration.is_finite() || duration < 0. {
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
            start_delay: f32::from_bits(word(child, 8)?),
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
    remaining
        .is_empty()
        .then_some(ModelEffectRecord { duration, children })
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
    fn startup_composite_reads_a_flash_without_a_camera_and_rejects_out_of_range_cues() {
        let payload = [
            7,
            21.0f32.to_bits(),
            0,
            u32::MAX,
            0,
            0,
            1,
            2,
            123,
            0,
            0,
            0,
            0.25f32.to_bits(),
            0,
        ];
        let size = (payload.len() as u32 + 1) * 4;
        let mut table = b"SED\0\x01\0\0\0\x31\x31\x34\0".to_vec();
        for value in [size, u32::MAX]
            .into_iter()
            .chain(payload)
            .chain([16, size, 976])
        {
            table.extend_from_slice(&value.to_le_bytes());
        }

        let startup = indexed_startup_composite(&table, 976).unwrap();
        assert_eq!(
            (startup.duration, startup.flash_delay, startup.flash_id),
            (21.0, 0.25, 123)
        );
        assert!(indexed_title_composite(&table, 976).is_none());
        let delay = 20 + 12 * 4;
        table[delay..delay + 4].copy_from_slice(&21.0f32.to_le_bytes());
        assert!(indexed_startup_composite(&table, 976).is_none());
    }

    #[test]
    fn title_composite_reads_model_children_before_camera_and_selects_root_open() {
        let payload = [
            7,
            14.3f32.to_bits(),
            0,
            u32::MAX,
            2,
            746,
            3,
            0,
            u32::MAX,
            970,
            3,
            0,
            u32::MAX,
            1,
            7006,
            2,
            3,
            0,
            1,
            2,
            28,
            0,
            0,
            0,
            0.25f32.to_bits(),
            4,
            9,
            1,
            0,
            0,
            0,
            0.5f32.to_bits(),
            9,
            0,
            0,
            0,
            0,
            3.55f32.to_bits(),
            14,
            0,
            100,
            0,
            0,
            9.0f32.to_bits(),
            14,
            1,
            150,
            0,
            0,
            0.75f32.to_bits(),
        ];
        let size = (payload.len() * 4) as u32;
        let mut table = b"SED\0\x01\0\0\0\x31\x31\x34\0".to_vec();
        for value in [size + 4, u32::MAX]
            .into_iter()
            .chain(payload)
            .chain([16, size + 4, 944])
        {
            table.extend_from_slice(&value.to_le_bytes());
        }

        let title = indexed_title_composite(&table, 944).unwrap();
        assert_eq!(title.duration, 14.3);
        assert_eq!(title.model_effects, [746, 970]);
        assert_eq!((title.camera_role, title.camera_clip), (7006, 2));
        assert_eq!(title.flashes, [(0.25, 28)]);
        assert_eq!(title.button_open, Some(3.55));
        assert_eq!(
            title.lens_cues,
            [
                TitleLensCue {
                    time: 0.75,
                    multiplier: 1.5
                },
                TitleLensCue {
                    time: 9.0,
                    multiplier: 1.0
                },
            ]
        );

        let command_count = 20 + 4 * (payload.len() - 25);
        table[command_count..command_count + 4].copy_from_slice(&5u32.to_le_bytes());
        assert!(indexed_title_composite(&table, 944).is_none());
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
            (28, 4.5f32.to_bits()),
            (32, 2),
            (child, 13580),
            (child + 4, 1),
            (child + 8, 2.25f32.to_bits()),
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

        let effect = indexed_model_effect_record(&bytes, 3922).unwrap();
        assert_eq!(effect.duration, 4.5);
        let children = effect.children;
        assert_eq!(children[0].model_id, 13580);
        assert_eq!(children[0].start_delay, 2.25);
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
