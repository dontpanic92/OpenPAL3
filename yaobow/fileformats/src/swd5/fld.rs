use std::io::{Read, Seek, SeekFrom};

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
    #[br(parse_with = parse_fld_triggers)]
    #[bw(ignore)]
    pub triggers: Vec<FldTrigger>,
}

/// Parse the trailing SWDHC `.fld` trigger volumes after `name` and `map_file`.
///
/// Layout verified across all 194 SWDHC `.fld` files:
/// - `f32` unknown, `u32` u1, `u32` u2, `u32` object_count
/// - `object_count` object records, each with a `u32` type at byte offset +33:
///   types 10 and 30 are 101 bytes; type 20 is 109 bytes.
/// - `u32` extra_count (0), `u32` trigger_count
/// - `trigger_count` × 100-byte trigger records:
///   `pos: [f32; 3]`, `rotation_deg: f32`, `extents: [f32; 3]`,
///   `reserved: [u32; 2]`, `script_name: [u8; 64]` (null-terminated).
///
/// Falls back to an empty list if a file ends early or uses an unrecognized
/// older SWD5 object layout, so map loading never fails.
fn parse_fld_triggers<R: Read + Seek>(
    reader: &mut R,
    _endian: binrw::Endian,
    _args: (),
) -> BinResult<Vec<FldTrigger>> {
    Ok(try_parse_fld_triggers(reader).unwrap_or_default())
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

fn try_parse_fld_triggers<R: Read + Seek>(reader: &mut R) -> std::io::Result<Vec<FldTrigger>> {
    let _f0 = read_f32_le(reader)?;
    let _u1 = read_u32_le(reader)?;
    let _u2 = read_u32_le(reader)?;
    let object_count = read_u32_le(reader)?;
    if object_count > 10_000 {
        return Ok(Vec::new());
    }

    for _ in 0..object_count {
        let mut head = [0u8; 37];
        reader.read_exact(&mut head)?;
        let obj_type = u32::from_le_bytes([head[33], head[34], head[35], head[36]]);
        let remaining: i64 = match obj_type {
            10 | 30 => 101 - 37,
            20 => 109 - 37,
            _ => return Ok(Vec::new()),
        };
        reader.seek(SeekFrom::Current(remaining))?;
    }

    let extra_count = read_u32_le(reader)?;
    if extra_count != 0 {
        return Ok(Vec::new());
    }
    let trigger_count = read_u32_le(reader)?;
    if trigger_count > 2_000 {
        return Ok(Vec::new());
    }

    let mut triggers = Vec::with_capacity(trigger_count as usize);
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
            triggers.push(FldTrigger {
                position: [px, py, pz],
                rotation_deg,
                extents: [ex, ey, ez],
                script_name,
            });
        }
    }

    Ok(triggers)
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
    fn parses_fld_triggers_after_mixed_object_types() {
        let mut buf = Vec::new();
        push_s32(&mut buf, "SuSwd_7");
        push_s32(&mut buf, "S5a_02b.map");
        buf.extend_from_slice(&0.75f32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&144u32.to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes()); // 2 objects

        // Object 0: type 10 (101 bytes)
        let mut obj0 = vec![0u8; 101];
        obj0[33..37].copy_from_slice(&10u32.to_le_bytes());
        buf.extend_from_slice(&obj0);

        // Object 1: type 20 (109 bytes)
        let mut obj1 = vec![0u8; 109];
        obj1[33..37].copy_from_slice(&20u32.to_le_bytes());
        buf.extend_from_slice(&obj1);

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
            fld.map_file.to_string().trim_end_matches('\0'),
            "S5a_02b.map"
        );
        assert_eq!(fld.triggers.len(), 1);
        assert_eq!(fld.triggers[0].script_name, "Transfer1501");
        assert!(fld.triggers[0].contains_point([105.0, -6.0, 195.0]));
        assert!(!fld.triggers[0].contains_point([115.0, -6.0, 200.0]));
    }
}
