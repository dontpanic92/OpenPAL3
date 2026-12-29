//! Sprite references and standard emitter properties in PAL5 `Config/Particle.tb`.

use super::uvlist::{UvFrame, UvListFile};
pub use crate::rwbs::particle::{SpriteAppearance, SpriteEmission};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum SpriteEmitterShape {
    #[default]
    Standard,
    Sphere {
        radius: f32,
        radius_gap: f32,
        use_sphere_emission: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpriteRotation {
    pub start: f32,
    pub start_bias: f32,
    pub end: f32,
    pub end_bias: f32,
}

impl SpriteRotation {
    /// Mirrors retail PAL5/PAL5Q's `RpPrtStdEmitterPrt2DRotate` gate (`1e-6` float equality).
    /// When false, retail uses constant `cRotate2d = start` and ignores `start_bias`.
    pub fn is_dynamic(self) -> bool {
        let approx_eq = |a: f32, b: f32| {
            let d = a - b;
            d < 1e-6 && d > -1e-6
        };
        !(approx_eq(self.end, self.start) && approx_eq(self.end_bias, self.start_bias))
    }
}

const HEADER_SIZE: usize = 16;
const ENTRY_SIZE: usize = 12;

pub struct ParticleTable<'a> {
    records: &'a [u8],
    directory: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplinePointList<'a> {
    pub filename: &'a str,
    pub sample_count: u32,
    pub use_directions: bool,
    pub selection: SplinePointSelection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplinePointSelection {
    Random,
    Sequential { first_index: u32 },
}

impl<'a> ParticleTable<'a> {
    pub fn read(bytes: &'a [u8]) -> Option<Self> {
        let header = bytes.get(..HEADER_SIZE)?;
        if &header[..4] != b"PRT\0" || &header[8..12] != b"104\0" {
            return None;
        }
        let count = u16::from_le_bytes(header[4..6].try_into().ok()?) as usize;
        let end = HEADER_SIZE.checked_add(word(header, 12)? as usize)?;
        Some(Self {
            records: bytes.get(..end)?,
            directory: bytes.get(end..end.checked_add(count * ENTRY_SIZE)?)?,
        })
    }

    pub fn sprite_frames<'uv>(&self, id: u32, uvlist: &'uv UvListFile) -> Option<&'uv [UvFrame]> {
        let record = self.sprite_record(id)?;
        // The particle stores the runtime sprite ID; UvListFile uses zero-based keys.
        let key = word(record, 8)?.checked_sub(1)?;
        Some(&uvlist.entries.get(&key)?.frames)
    }

    /// The main particle manager directly appends a sprite when this flag is nonzero.
    pub fn sprite_appends_to_alpha_queue(&self, id: u32) -> Option<bool> {
        Some(word(self.sprite_record(id)?, 0x254)? != 0)
    }

    /// Primary spline source for the shape-3 emitter, not its secondary motion spline.
    pub fn spline_point_list(&self, id: u32) -> Option<SplinePointList<'a>> {
        let record = self.record(id)?;
        if word(record, 4)? != 3 {
            return None;
        }
        let name = record.get(0xe0..0x100)?;
        let end = name.iter().position(|&b| b == 0)?;
        let filename = std::str::from_utf8(&name[..end]).ok()?;
        let sample_count = word(record, 0x104)?;
        if filename.is_empty() || sample_count == 0 {
            return None;
        }
        let use_directions = match word(record, 0x108)? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let selection = if word(record, 0x10c)? != 0 {
            SplinePointSelection::Random
        } else {
            let first_index = word(record, 0x110)?;
            if first_index >= sample_count {
                return None;
            }
            SplinePointSelection::Sequential { first_index }
        };
        Some(SplinePointList {
            filename,
            sample_count,
            use_directions,
            selection,
        })
    }

    pub fn sprite_randomizes_atlas(&self, id: u32) -> Option<bool> {
        match word(self.sprite_record(id)?, 0x258)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    pub fn sprite_emitter_shape(&self, id: u32) -> Option<SpriteEmitterShape> {
        let record = self.sprite_record(id)?;
        match word(record, 4)? {
            0 => Some(SpriteEmitterShape::Standard),
            2 => {
                let radius = f32::from_bits(word(record, 0xd4)?);
                let radius_gap = f32::from_bits(word(record, 0xd8)?);
                let use_sphere_emission = match *record.get(0xdc)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                (radius.is_finite() && radius_gap.is_finite()).then_some(
                    SpriteEmitterShape::Sphere {
                        radius,
                        radius_gap,
                        use_sphere_emission,
                    },
                )
            }
            _ => None,
        }
    }

    pub fn sprite_rotation(&self, id: u32) -> Option<SpriteRotation> {
        let record = self.sprite_record(id)?;
        let start = f32::from_bits(word(record, 0xa0)?);
        let start_bias = f32::from_bits(word(record, 0xa4)?);
        let end = f32::from_bits(word(record, 0xa8)?);
        let end_bias = f32::from_bits(word(record, 0xac)?);
        (start.is_finite() && start_bias.is_finite() && end.is_finite() && end_bias.is_finite())
            .then_some(SpriteRotation {
                start,
                start_bias,
                end,
                end_bias,
            })
    }

    pub fn sprite_emission(&self, id: u32) -> Option<SpriteEmission> {
        let record = self.sprite_record(id)?;
        let scalar = |offset| word(record, offset).map(f32::from_bits);
        let vector = |offset| Some([scalar(offset)?, scalar(offset + 4)?, scalar(offset + 8)?]);

        // The native standard emitter consumes the block at 0x24; its biases
        // are symmetric amplitudes, not pairs of minimum and maximum values.
        Some(SpriteEmission {
            spawn_half_extents: vector(0x24)?,
            batch_size: word(record, 0x30)?,
            burst_count: word(record, 0x34)? as i32,
            burst_count_bias: word(record, 0x38)? as i32,
            interval: scalar(0x3c)?,
            interval_bias: scalar(0x40)?,
            lifetime: scalar(0x44)?,
            lifetime_bias: scalar(0x48)?,
            speed: scalar(0x4c)?,
            speed_bias: scalar(0x50)?,
            direction: vector(0x54)?,
            direction_bias: vector(0x60)?,
            acceleration: vector(0x6c)?,
        })
    }

    pub fn sprite_appearance(&self, id: u32) -> Option<SpriteAppearance> {
        let record = self.sprite_record(id)?;
        // The standard billboard profile owns per-particle size and RGBA;
        // other sprite classes (including strips) use different properties.
        if word(record, 0x0c)? != 0
            || word(record, 0x100)? != 1
            || word(record, 0x13c)? != u32::MAX
            || word(record, 0x250)? != 0
        {
            return None;
        }
        let scalar = |offset| word(record, offset).map(f32::from_bits);
        let pair = |offset| Some([scalar(offset)?, scalar(offset + 4)?]);
        let key_count = word(record, 0x150)? as usize;
        if !(3..=8).contains(&key_count) {
            return None;
        }
        let mut colors = Vec::with_capacity(key_count);
        for i in 0..key_count {
            let key = 0x150 + i * 0x10;
            let time = scalar(key + 4)?;
            // This profile has no randomized key times or color values.
            if !time.is_finite()
                || !(0.0..=1.0).contains(&time)
                || colors.last().is_some_and(|(prev, _)| time <= *prev)
                || word(record, key + 8)? != 0
                || word(record, key + 16)? != 0
            {
                return None;
            }
            colors.push((time, word(record, key + 12)?.to_le_bytes()));
        }
        Some(SpriteAppearance {
            start_size: pair(0x80)?,
            end_size: pair(0x88)?,
            start_size_bias: pair(0x90)?,
            end_size_bias: pair(0x98)?,
            colors,
            blend: [word(record, 0x18)?, word(record, 0x1c)?],
        })
    }

    fn sprite_record(&self, id: u32) -> Option<&[u8]> {
        let record = self.record(id)?;
        // Retail `word[0x04]` selects the RenderWare emitter shape:
        // 0 = standard box, 2 = RpPrtAdv sphere (`0x1000008`).
        // Shape 3 shares the billboard properties but has a separate spawn profile.
        matches!(word(record, 4)?, 0 | 2 | 3).then_some(record)
    }

    fn record(&self, id: u32) -> Option<&'a [u8]> {
        let entry = self
            .directory
            .chunks_exact(ENTRY_SIZE)
            .find(|entry| word(entry, 8) == Some(id))?;
        let start = word(entry, 0)? as usize;
        let len = word(entry, 4)? as usize;
        if start < HEADER_SIZE || len < 12 {
            return None;
        }
        self.records.get(start..start.checked_add(len)?)
    }
}

/// Read the authored knots of a grouped, open PAL5-family particle spline.
pub fn read_particle_spline(bytes: &[u8]) -> Option<Vec<[f32; 3]>> {
    fn chunk(bytes: &[u8], kind: u32) -> Option<(&[u8], &[u8])> {
        if word(bytes, 0)? != kind {
            return None;
        }
        bytes.get(12..)?.split_at_checked(word(bytes, 4)? as usize)
    }

    let (_, bytes) = chunk(bytes, 0x29)?;
    let (spline, bytes) = chunk(bytes, 0x0c)?;
    let (group_end, trailing) = chunk(bytes, 0x2a)?;
    let count = word(spline, 0x20)? as usize;
    let triples = spline.get(0x28..)?;
    if !group_end.is_empty()
        || !trailing.is_empty()
        || word(spline, 0x24)? != 1
        || count < 4
        || triples.len() != count.checked_mul(12)?
    {
        return None;
    }
    triples
        .chunks_exact(12)
        .map(|p| {
            let xyz = [word(p, 0)?, word(p, 4)?, word(p, 8)?].map(f32::from_bits);
            xyz.iter().all(|v| v.is_finite()).then_some(xyz)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleSplineSample {
    pub position: [f32; 3],
    pub direction: [f32; 3],
}

pub struct ParticleSpline {
    controls: Vec<[f32; 3]>,
}

impl ParticleSpline {
    pub fn fit(knots: &[[f32; 3]]) -> Option<Self> {
        const MAX_WINDOW: usize = 10;
        if knots.len() < 4 || !knots.iter().flatten().all(|v| v.is_finite()) {
            return None;
        }
        let width = knots.len().min(MAX_WINDOW);
        let mut inverse = [[0.0; MAX_WINDOW]; MAX_WINDOW];
        for column in 0..width {
            // At each knot, the three neighboring controls have weights 1:4:1.
            // Reflection doubles the off-diagonal entry at the two endpoints.
            let mut diagonal = [4.0; MAX_WINDOW];
            let mut rhs = [0.0; MAX_WINDOW];
            rhs[column] = 6.0;
            let upper = |i| if i == 0 { 2.0 } else { 1.0 };
            for i in 1..width {
                let lower = if i == width - 1 { 2.0 } else { 1.0 };
                let factor = lower / diagonal[i - 1];
                diagonal[i] -= factor * upper(i - 1);
                rhs[i] -= factor * rhs[i - 1];
            }
            let mut next = 0.0;
            for i in (0..width).rev() {
                next = (rhs[i] - upper(i) * next) / diagonal[i];
                inverse[i][column] = next as f32;
            }
        }

        let mut controls = Vec::with_capacity(knots.len().checked_add(2)?);
        controls.push([0.0; 3]);
        for i in 0..knots.len() {
            let start = i.saturating_sub(width / 2).min(knots.len() - width);
            controls.push(weighted_sum(
                &knots[start..start + width],
                &inverse[i - start][..width],
            ));
        }
        controls[0] = controls[2];
        controls.push(controls[knots.len() - 1]);
        controls
            .iter()
            .flatten()
            .all(|v| v.is_finite())
            .then_some(Self { controls })
    }

    /// Sample the primary mode-1 point list at `i * (1 / count)`, excluding its end.
    pub fn point_list(&self, count: u32) -> impl Iterator<Item = ParticleSplineSample> + '_ {
        let step = 1.0 / count as f32;
        (0..count).map(move |i| self.sample(i as f32 * step))
    }

    fn sample(&self, t: f32) -> ParticleSplineSample {
        let spans = self.controls.len() - 3;
        let parameter = t * spans as f32;
        let span = (parameter as usize).min(spans - 1);
        let grid = (parameter - span as f32).min(1.0) * 256.0;
        let cell = (grid as usize).min(255);
        let fraction = f64::from(grid - cell as f32);
        let left = spline_basis(cell as f64 / 256.0);
        let right = spline_basis((cell + 1) as f64 / 256.0);
        let interpolate = |a: [f32; 4], b: [f32; 4]| {
            std::array::from_fn::<_, 4, _>(|i| {
                let (a, b) = (f64::from(a[i]), f64::from(b[i]));
                (a + (b - a) * fraction) as f32
            })
        };
        let controls = &self.controls[span..span + 4];
        let position = weighted_sum(controls, &interpolate(left.0, right.0));
        let tangent = weighted_sum(controls, &interpolate(left.1, right.1));
        let squared: f64 = tangent.into_iter().map(|x| f64::from(x).powi(2)).sum();
        let inverse_length = squared.sqrt().recip();
        let direction = if squared > 0.0 {
            tangent.map(|x| (f64::from(x) * inverse_length) as f32)
        } else {
            [0.0, 1.0, 0.0]
        };
        ParticleSplineSample {
            position,
            direction,
        }
    }
}

fn weighted_sum(points: &[[f32; 3]], weights: &[f32]) -> [f32; 3] {
    let mut result = [0.0; 3];
    for (point, &weight) in points.iter().zip(weights) {
        for (sum, &coordinate) in result.iter_mut().zip(point) {
            *sum = (f64::from(*sum) + f64::from(weight) * f64::from(coordinate)) as f32;
        }
    }
    result
}

fn spline_basis(t: f64) -> ([f32; 4], [f32; 4]) {
    let u = 1.0 - t;
    let t2 = t * t;
    let t3 = t2 * t;
    let position = [
        u * u * u / 6.0,
        (4.0 - 6.0 * t2 + 3.0 * t3) / 6.0,
        (1.0 + 3.0 * t + 3.0 * t2 - 3.0 * t3) / 6.0,
        t3 / 6.0,
    ];
    let derivative = [
        -u * u / 2.0,
        -2.0 * t + 1.5 * t2,
        0.5 + t - 1.5 * t2,
        t2 / 2.0,
    ];
    (position.map(|v| v as f32), derivative.map(|v| v as f32))
}

fn word(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprite_queue_selector_is_independent_of_adjacent_flags() {
        let mut bytes = b"PRT\0\x01\0\0\0\x31\x30\x34\0".to_vec();
        let len = 0x268u32;
        bytes.extend_from_slice(&len.to_le_bytes());
        let start = bytes.len();
        bytes.resize(start + len as usize, 0);
        bytes[start + 0x250] = 1;
        bytes[start + 0x258] = 1;
        for word in [start as u32, len, 2182] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        let selector = |bytes: &[u8]| {
            ParticleTable::read(bytes)
                .unwrap()
                .sprite_appends_to_alpha_queue(2182)
        };
        assert_eq!(selector(&bytes), Some(false));
        bytes[start + 0x254] = 2;
        assert_eq!(selector(&bytes), Some(true));
        bytes[start + 4] = 9;
        assert_eq!(selector(&bytes), None);
    }

    #[test]
    fn fitted_point_list_interpolates_authored_knots_and_excludes_endpoint() {
        let knots = [[1., 0., 0.], [2., 0., 0.], [4., 0., 0.], [7., 0., 0.]];
        let spline = ParticleSpline::fit(&knots).unwrap();
        let samples: Vec<_> = spline.point_list(3).collect();
        assert_eq!(samples.len(), 3);
        for (sample, knot) in samples.iter().zip(knots) {
            assert!((sample.position[0] - knot[0]).abs() < 1e-6);
        }
        assert_eq!(samples[0].direction, [0., 1., 0.]);
        assert_eq!(samples[1].direction, [1., 0., 0.]);
        assert_eq!(spline.point_list(0).count(), 0);
    }

    #[test]
    fn fitted_spline_only_uses_the_local_ten_knot_window() {
        let mut knots: Vec<_> = (0..15).map(|i| [i as f32, 0., 0.]).collect();
        let spline = ParticleSpline::fit(&knots).unwrap();
        let at_start = spline.point_list(16).nth(1).unwrap();
        knots[10][1] = 100.0;
        let changed = ParticleSpline::fit(&knots).unwrap();
        assert_eq!(changed.point_list(16).nth(1).unwrap(), at_start);
        assert_ne!(
            changed.point_list(16).nth(11),
            spline.point_list(16).nth(11)
        );
    }

    #[test]
    fn shape_three_reads_primary_spline_without_enabling_sprite_playback() {
        let mut bytes = b"PRT\0\x01\0\0\0\x31\x30\x34\0".to_vec();
        let len = 0x140u32;
        bytes.extend_from_slice(&len.to_le_bytes());
        let start = bytes.len();
        bytes.resize(start + len as usize, 0);
        let record = &mut bytes[start..];
        record[4] = 3;
        record[0xe0..0xec].copy_from_slice(b"primary.rws\0");
        record[0x104..0x108].copy_from_slice(&30u32.to_le_bytes());
        record[0x108..0x10c].copy_from_slice(&1u32.to_le_bytes());
        record[0x10c..0x110].copy_from_slice(&1u32.to_le_bytes());
        record[0x110..0x114].copy_from_slice(&1u32.to_le_bytes());
        record[0x114..0x122].copy_from_slice(b"secondary.rws\0");
        for word in [start as u32, len, 2219] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        let table = ParticleTable::read(&bytes).unwrap();
        assert_eq!(
            table.spline_point_list(2219),
            Some(SplinePointList {
                filename: "primary.rws",
                sample_count: 30,
                use_directions: true,
                selection: SplinePointSelection::Random,
            })
        );
        assert!(table.sprite_emitter_shape(2219).is_none());
        bytes[start + 0x10c] = 0;
        let sequential = ParticleTable::read(&bytes)
            .unwrap()
            .spline_point_list(2219)
            .unwrap();
        assert_eq!(
            sequential.selection,
            SplinePointSelection::Sequential { first_index: 1 }
        );
        bytes[start + 0x110] = 30;
        assert!(
            ParticleTable::read(&bytes)
                .unwrap()
                .spline_point_list(2219)
                .is_none()
        );
        bytes[start + 0x110] = 0;
        bytes[start + 0x104] = 0;
        assert!(
            ParticleTable::read(&bytes)
                .unwrap()
                .spline_point_list(2219)
                .is_none()
        );
    }

    #[test]
    fn open_particle_spline_checks_chunk_and_control_point_bounds() {
        fn chunk(bytes: &mut Vec<u8>, kind: u32, payload: &[u8]) {
            for word in [kind, payload.len() as u32, 0x1c020065] {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            bytes.extend_from_slice(payload);
        }

        let points = [[0., 1., 2.], [3., 4., 5.], [6., 7., 8.], [-1., -2., -3.]];
        let mut payload = vec![0; 0x20];
        for word in [4u32, 1] {
            payload.extend_from_slice(&word.to_le_bytes());
        }
        for xyz in points {
            for value in xyz {
                payload.extend_from_slice(&f32::to_le_bytes(value));
            }
        }
        let mut bytes = Vec::new();
        chunk(&mut bytes, 0x29, &[0; 16]);
        let spline = bytes.len() + 12;
        chunk(&mut bytes, 0x0c, &payload);
        chunk(&mut bytes, 0x2a, &[]);

        assert_eq!(
            read_particle_spline(&bytes).as_deref(),
            Some(points.as_slice())
        );
        assert!(read_particle_spline(&bytes[..bytes.len() - 1]).is_none());
        bytes[spline + 0x28..spline + 0x2c].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(read_particle_spline(&bytes).is_none());
    }

    #[test]
    fn resolves_sprite_by_directory_id_without_reading_past_record() {
        let mut bytes = b"PRT\0\x01\0\x2a\0\x31\x30\x34\0".to_vec();
        for word in [12u32, 0, 0, 1, 16, 12, 42] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        let mut uvlist = UvListFile::default();
        uvlist.entries.insert(
            0,
            super::super::uvlist::UvListEntry {
                frames: vec![UvFrame {
                    u0: 0.0,
                    u1: 1.0,
                    v0: 0.0,
                    v1: 1.0,
                    atlas: "splash".into(),
                }],
            },
        );
        let particles = ParticleTable::read(&bytes).unwrap();
        assert_eq!(
            particles.sprite_frames(42, &uvlist).unwrap()[0].atlas,
            "splash"
        );
        assert!(particles.sprite_frames(41, &uvlist).is_none());
        assert!(particles.sprite_emission(42).is_none());
        assert!(particles.sprite_appearance(42).is_none());
        bytes[32..36].copy_from_slice(&13u32.to_le_bytes());
        let particles = ParticleTable::read(&bytes).unwrap();
        assert!(particles.sprite_frames(42, &uvlist).is_none());
    }

    #[test]
    fn sprite_rotation_reads_all_four_fields_and_classifies_dynamic_gate() {
        let make_table = |rot: [f32; 4]| {
            let record_len = 0xb0u32;
            let mut record = vec![0u8; record_len as usize];
            for (i, v) in rot.iter().enumerate() {
                record[0xa0 + i * 4..0xa4 + i * 4].copy_from_slice(&v.to_le_bytes());
            }
            let mut bytes = b"PRT\0\x01\0\x2a\0\x31\x30\x34\0".to_vec();
            bytes.extend_from_slice(&record_len.to_le_bytes());
            bytes.extend_from_slice(&record);
            for word in [16u32, record_len, 12] {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            bytes
        };

        // Matches shipped PAL5/PAL5Q record #12: (0.0, 0.5, 0.5, 2.5)
        let bytes = make_table([0.0, 0.5, 0.5, 2.5]);
        let table = ParticleTable::read(&bytes).unwrap();
        let rot = table.sprite_rotation(12).unwrap();
        assert_eq!(
            rot,
            SpriteRotation {
                start: 0.0,
                start_bias: 0.5,
                end: 0.5,
                end_bias: 2.5,
            }
        );
        assert!(rot.is_dynamic());

        // Equal start/end and equal biases (even nonzero) stay static per retail 0x65daf0.
        let bytes_static = make_table([1.25, 0.5, 1.25, 0.5]);
        let rot_static = ParticleTable::read(&bytes_static)
            .unwrap()
            .sprite_rotation(12)
            .unwrap();
        assert!(!rot_static.is_dynamic());

        // Negative biases remain valid (retail idiv yields non-negative remainder).
        let bytes_neg = make_table([0.0, -0.5, 1.0, -0.25]);
        let rot_neg = ParticleTable::read(&bytes_neg)
            .unwrap()
            .sprite_rotation(12)
            .unwrap();
        assert!(rot_neg.is_dynamic());
        assert_eq!(rot_neg.start_bias, -0.5);
        assert_eq!(rot_neg.end_bias, -0.25);

        // Non-finite values are rejected.
        let bytes_nan = make_table([0.0, f32::NAN, 1.0, 0.0]);
        assert!(
            ParticleTable::read(&bytes_nan)
                .unwrap()
                .sprite_rotation(12)
                .is_none()
        );
    }

    #[test]
    fn sprite_emitter_shape_parses_standard_and_sphere_and_rejects_type_3() {
        let make_record = |emitter_type: u32, radius: f32, radius_gap: f32, use_sphere: u8| {
            let record_len = 0xe4u32;
            let mut record = vec![0u8; record_len as usize];
            record[4..8].copy_from_slice(&emitter_type.to_le_bytes());
            record[0xd4..0xd8].copy_from_slice(&radius.to_le_bytes());
            record[0xd8..0xdc].copy_from_slice(&radius_gap.to_le_bytes());
            record[0xdc] = use_sphere;
            let mut bytes = b"PRT\0\x01\0\x2a\0\x31\x30\x34\0".to_vec();
            bytes.extend_from_slice(&record_len.to_le_bytes());
            bytes.extend_from_slice(&record);
            for word in [16u32, record_len, 3] {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            bytes
        };

        let std_bytes = make_record(0, 0.0, 0.0, 0);
        assert_eq!(
            ParticleTable::read(&std_bytes)
                .unwrap()
                .sprite_emitter_shape(3),
            Some(SpriteEmitterShape::Standard)
        );

        // Matches shipped PAL5/PAL5Q record #3: type 2, radius=8.0, radius_gap=1.0, use_sphere=1.
        let sph_bytes = make_record(2, 8.0, 1.0, 1);
        assert_eq!(
            ParticleTable::read(&sph_bytes)
                .unwrap()
                .sprite_emitter_shape(3),
            Some(SpriteEmitterShape::Sphere {
                radius: 8.0,
                radius_gap: 1.0,
                use_sphere_emission: true,
            })
        );

        // Invalid boolean byte or non-finite floats are rejected.
        let bad_flag = make_record(2, 8.0, 1.0, 2);
        assert!(
            ParticleTable::read(&bad_flag)
                .unwrap()
                .sprite_emitter_shape(3)
                .is_none()
        );
        let bad_nan = make_record(2, f32::NAN, 1.0, 1);
        assert!(
            ParticleTable::read(&bad_nan)
                .unwrap()
                .sprite_emitter_shape(3)
                .is_none()
        );

        // Type 3 (`.rws` spline pointlist) remains rejected.
        let type3 = make_record(3, 8.0, 1.0, 1);
        assert!(
            ParticleTable::read(&type3)
                .unwrap()
                .sprite_emitter_shape(3)
                .is_none()
        );
    }
}
