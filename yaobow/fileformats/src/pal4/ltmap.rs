//! PAL4 `<block>_ltMap.cfg` — per-scene lightmap modulation config.
//!
//! Four little-endian floats: the RGB `Saturation` and scalar `Brightness`
//! inputs of retail `MatFX/Shader/ltMap.fx`. Retail installs this BSP pass
//! only when the sidecar opens; zero brightness means no boost, not absence.

use std::io::Read;

use byteorder::{LittleEndian, ReadBytesExt};

/// Per-scene lightmap modulation config (16 bytes).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LtMapCfg {
    /// Multiplies the baked result's RGB, but not its alpha.
    pub saturation: [f32; 3],
    /// The shader multiplies the baked result's RGBA by `1 + brightness`.
    pub brightness: f32,
}

impl LtMapCfg {
    pub fn read<R: Read>(reader: &mut R) -> std::io::Result<Self> {
        let r = reader.read_f32::<LittleEndian>()?;
        let g = reader.read_f32::<LittleEndian>()?;
        let b = reader.read_f32::<LittleEndian>()?;
        let w = reader.read_f32::<LittleEndian>()?;
        Ok(Self {
            saturation: [r, g, b],
            brightness: w,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn encode(r: f32, g: f32, b: f32, w: f32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(16);
        buf.extend_from_slice(&r.to_le_bytes());
        buf.extend_from_slice(&g.to_le_bytes());
        buf.extend_from_slice(&b.to_le_bytes());
        buf.extend_from_slice(&w.to_le_bytes());
        buf
    }

    /// Q01 (day, warm).
    #[test]
    fn parses_q01_day_sample() {
        let buf = encode(0.98, 1.00, 0.85, 0.76);
        let cfg = LtMapCfg::read(&mut Cursor::new(buf)).unwrap();
        assert_eq!(cfg.saturation, [0.98, 1.0, 0.85]);
        assert_eq!(cfg.brightness, 0.76);
    }

    /// Q01Y (night, cool blue).
    #[test]
    fn parses_q01y_night_sample() {
        let buf = encode(0.52, 0.76, 1.00, 0.40);
        let cfg = LtMapCfg::read(&mut Cursor::new(buf)).unwrap();
        assert_eq!(cfg.saturation, [0.52, 0.76, 1.0]);
        assert_eq!(cfg.brightness, 0.40);
    }

    #[test]
    fn preserves_authored_zero_brightness() {
        let cfg = LtMapCfg::read(&mut Cursor::new(encode(0.73, 0.8, 1.0, 0.0))).unwrap();
        assert_eq!(cfg.brightness, 0.0);
    }

    #[test]
    fn rejects_truncated_input() {
        let buf = vec![0u8; 12]; // 12 bytes instead of 16
        assert!(LtMapCfg::read(&mut Cursor::new(buf)).is_err());
    }
}
