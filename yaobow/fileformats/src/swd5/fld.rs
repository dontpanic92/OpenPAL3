use std::io::{Read, Seek};

use binrw::{BinRead, BinResult, BinWrite};

use super::Sized32Big5String;

#[derive(Debug, Clone, PartialEq)]
pub struct FldTrigger {
    pub position: [f32; 3],
    pub rotation_deg: f32,
    pub extents: [f32; 3],
    pub script_name: String,
}

impl FldTrigger {
    /// Returns true if `pos` lies inside this trigger's oriented box in XZ
    /// (rotated by `rotation_deg` around Y) and within vertical tolerance.
    pub fn contains_point(&self, pos: [f32; 3]) -> bool {
        let dx = pos[0] - self.position[0];
        let dy = pos[1] - self.position[1];
        let dz = pos[2] - self.position[2];

        let rad = (-self.rotation_deg).to_radians();
        let (sin, cos) = rad.sin_cos();
        let lx = dx * cos - dz * sin;
        let lz = dx * sin + dz * cos;

        let hx = self.extents[0].abs();
        let hy = self.extents[1].abs().max(20.0);
        let hz = self.extents[2].abs();

        lx.abs() <= hx && ly_within(dy, hy) && lz.abs() <= hz
    }
}

fn ly_within(dy: f32, hy: f32) -> bool {
    dy.abs() <= hy
}

#[derive(Debug, BinRead, BinWrite)]
#[brw(little)]
pub struct Fld {
    pub name: Sized32Big5String,
    pub map_file: Sized32Big5String,
    #[br(parse_with = parse_fld_contents)]
    #[bw(ignore)]
    pub contents: FldContents,
}

#[derive(Debug, Default)]
pub struct FldContents {
    pub static_models: Vec<FldStaticModel>,
    pub traps: Vec<FldTrap>,
    pub triggers: Vec<FldTrigger>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FldTrap {
    pub instance_id: i32,
    pub resource_id: i32,
    pub hidden: bool,
    pub position: [f32; 3],
    pub scale_percent: [f32; 3],
    pub yaw_deg: f32,
}

#[derive(Debug, PartialEq)]
pub struct FldStaticModel {
    pub resource_id: i32,
    pub position: [f32; 3],
    pub scale_percent: [f32; 3],
    pub pitch_deg: f32,
    pub yaw_deg: f32,
}

fn parse_fld_contents<R: Read + Seek>(
    reader: &mut R,
    _endian: binrw::Endian,
    _args: (),
) -> BinResult<FldContents> {
    match try_parse_fld_contents(reader) {
        Ok(contents) => Ok(contents),
        Err(error) => {
            log::warn!("Could not parse SWD field objects and triggers: {error:#}");
            Ok(FldContents::default())
        }
    }
}

fn read_u32_le<R: Read>(r: &mut R) -> std::io::Result<u32> {
    let mut buf = [0u8; 4];
    r.read_exact(&mut buf)?;
    Ok(u32::from_le_bytes(buf))
}

fn read_f32_le<R: Read>(r: &mut R) -> std::io::Result<f32> {
    let mut buf = [0u8; 4];
    r.read_exact(&mut buf)?;
    Ok(f32::from_le_bytes(buf))
}

fn try_parse_fld_contents<R: Read + Seek>(reader: &mut R) -> anyhow::Result<FldContents> {
    let _f0 = read_f32_le(reader)?;
    let gameplay_count = read_u32_le(reader)?;
    let static_offset = u64::from(read_u32_le(reader)?);
    let object_count = read_u32_le(reader)?;
    anyhow::ensure!(
        object_count <= 10_000,
        "invalid field object count {object_count}"
    );

    let mut contents = FldContents::default();
    let mut valid_static_boundary = gameplay_count == 0;
    for i in 0..object_count {
        if i == gameplay_count && gameplay_count != 0 {
            valid_static_boundary = reader.stream_position()? == static_offset;
        }
        let mut record = [0u8; 109];
        reader.read_exact(&mut record[..37])?;
        let u32_at =
            |offset: usize| u32::from_le_bytes(record[offset..offset + 4].try_into().unwrap());
        let kind = u32_at(33);
        let resource_id = u32_at(0) as i32;
        let instance_id = u32_at(12) as i32;
        let is_active_trap = instance_id != 0 && record[7] == 1 && u32_at(16) & 0x0e != 0;
        let length = match kind {
            10 | 30 => 101,
            20 => 109,
            _ => anyhow::bail!("unsupported field object type {kind}"),
        };
        reader.read_exact(&mut record[37..length])?;
        if kind == 10 {
            let f32_at =
                |offset| f32::from_le_bytes(record[offset..offset + 4].try_into().unwrap());
            let position = [f32_at(89), f32_at(93), f32_at(97)];
            let scale_percent = [f32_at(61), f32_at(65), f32_at(69)];
            let yaw_deg = f32_at(77);
            if i < gameplay_count {
                if is_active_trap {
                    contents.traps.push(FldTrap {
                        instance_id,
                        resource_id,
                        hidden: record[4] != 0,
                        position,
                        scale_percent,
                        yaw_deg,
                    });
                }
            } else if valid_static_boundary {
                contents.static_models.push(FldStaticModel {
                    resource_id,
                    position,
                    scale_percent,
                    pitch_deg: f32_at(73),
                    yaw_deg,
                });
            }
        }
    }
    if gameplay_count > object_count || (gameplay_count < object_count && !valid_static_boundary) {
        log::warn!(
            "Invalid static model boundary in SWD field: {gameplay_count} at {static_offset}"
        );
    }

    let extra_count = read_u32_le(reader)?;
    if extra_count != 0 {
        log::warn!("Unsupported SWD field extra record count {extra_count}; skipping triggers");
        return Ok(contents);
    }
    let trigger_count = read_u32_le(reader)?;
    if trigger_count > 2_000 {
        log::warn!("Invalid SWD field trigger count {trigger_count}");
        return Ok(contents);
    }

    contents.triggers.reserve(trigger_count as usize);
    for _ in 0..trigger_count {
        let px = read_f32_le(reader)?;
        let py = read_f32_le(reader)?;
        let pz = read_f32_le(reader)?;
        let rotation_deg = read_f32_le(reader)?;
        let ex = read_f32_le(reader)?;
        let ey = read_f32_le(reader)?;
        let ez = read_f32_le(reader)?;
        let _r0 = read_u32_le(reader)?;
        let _r1 = read_u32_le(reader)?;
        let mut name_buf = [0u8; 64];
        reader.read_exact(&mut name_buf)?;
        let end = name_buf
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(name_buf.len());
        let (cow, had_errors) = encoding_rs::BIG5.decode_without_bom_handling(&name_buf[..end]);
        let decoded = if had_errors {
            cow.replace('\u{FFFD}', "")
        } else {
            cow.into_owned()
        };
        let script_name = decoded.trim().to_string();

        if !script_name.is_empty() {
            contents.triggers.push(FldTrigger {
                position: [px, py, pz],
                rotation_deg,
                extents: [ex, ey, ez],
                script_name,
            });
        }
    }

    Ok(contents)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn push_s32(buf: &mut Vec<u8>, s: &str) {
        let bytes = s.as_bytes();
        buf.extend_from_slice(&(bytes.len() as u32 + 1).to_le_bytes());
        buf.extend_from_slice(bytes);
        buf.push(0);
    }

    #[test]
    fn separates_static_models_from_gameplay_objects_and_reads_triggers() {
        let mut buf = Vec::new();
        push_s32(&mut buf, "SuSwd_7");
        push_s32(&mut buf, "S5a_02b.map");
        buf.extend_from_slice(&0.75f32.to_le_bytes());
        buf.extend_from_slice(&3u32.to_le_bytes());
        let static_offset = (buf.len() + 8 + 3 * 101) as u32;
        buf.extend_from_slice(&static_offset.to_le_bytes());
        buf.extend_from_slice(&5u32.to_le_bytes());

        // Object 0: type 10 (101 bytes)
        let mut obj0 = vec![0u8; 101];
        obj0[..4].copy_from_slice(&22008i32.to_le_bytes());
        obj0[4] = 1;
        obj0[7] = 1;
        obj0[12..16].copy_from_slice(&7110i32.to_le_bytes());
        obj0[16..20].copy_from_slice(&2u32.to_le_bytes());
        obj0[33..37].copy_from_slice(&10u32.to_le_bytes());
        obj0[77..81].copy_from_slice(&270f32.to_le_bytes());
        obj0[89..93].copy_from_slice(&177f32.to_le_bytes());
        buf.extend_from_slice(&obj0);

        // A gameplay actor is not a trap even when its active byte is set.
        obj0[16..20].copy_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&obj0);

        obj0[12..16].copy_from_slice(&0i32.to_le_bytes());
        obj0[16..20].copy_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&obj0);

        // Type 20 (109 bytes)
        let mut obj1 = vec![0u8; 109];
        obj1[33..37].copy_from_slice(&20u32.to_le_bytes());
        buf.extend_from_slice(&obj1);

        let mut obj2 = [0u8; 101];
        obj2[..4].copy_from_slice(&15001i32.to_le_bytes());
        obj2[33..37].copy_from_slice(&10u32.to_le_bytes());
        for (offset, value) in [
            (49, 999.),
            (61, 125.),
            (65, 50.),
            (69, 75.),
            (73, 15.),
            (77, 90.),
            (89, 80.),
            (93, -20.),
            (97, 103.),
        ] {
            obj2[offset..offset + 4].copy_from_slice(&f32::to_le_bytes(value));
        }
        buf.extend_from_slice(&obj2);

        // extra_count = 0, trigger_count = 1
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());

        // Trigger 0
        buf.extend_from_slice(&100.0f32.to_le_bytes());
        buf.extend_from_slice(&(-6.0f32).to_le_bytes());
        buf.extend_from_slice(&200.0f32.to_le_bytes());
        buf.extend_from_slice(&0.0f32.to_le_bytes());
        buf.extend_from_slice(&10.0f32.to_le_bytes());
        buf.extend_from_slice(&10.0f32.to_le_bytes());
        buf.extend_from_slice(&10.0f32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        let mut name = [0u8; 64];
        name[..12].copy_from_slice(b"Transfer1501");
        buf.extend_from_slice(&name);

        let fld = Fld::read(&mut Cursor::new(buf)).unwrap();
        assert_eq!(
            fld.contents.traps,
            [FldTrap {
                instance_id: 7110,
                resource_id: 22008,
                hidden: true,
                position: [177., 0., 0.],
                scale_percent: [0.; 3],
                yaw_deg: 270.,
            }]
        );
        assert_eq!(
            fld.map_file.to_string().trim_end_matches('\0'),
            "S5a_02b.map"
        );
        assert_eq!(
            fld.contents.static_models,
            [FldStaticModel {
                resource_id: 15001,
                position: [80., -20., 103.],
                scale_percent: [125., 50., 75.],
                pitch_deg: 15.,
                yaw_deg: 90.,
            }]
        );
        assert_eq!(fld.contents.triggers.len(), 1);
        let trigger = &fld.contents.triggers[0];
        assert_eq!(trigger.script_name, "Transfer1501");
        assert!(trigger.contains_point([105.0, -6.0, 195.0]));
        assert!(!trigger.contains_point([115.0, -6.0, 200.0]));
    }
}
