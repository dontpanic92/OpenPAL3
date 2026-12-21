//! Bounded non-star `RtkPrtStdAtomicObject` particle emitter (`H_077` dust and
//! `H_187` effect wall). This does not admit a GOB effect.

use std::{path::PathBuf, rc::Rc, sync::Arc};

use fileformats::utils::{Pal4Node, Pal4NodeProperty};
use radiance::{
    math::{Mat44, Transform, Vec2, Vec3},
    rendering::{
        BlendMode, CullMode, DepthMode, MaterialDef, MaterialParams, TextureDef, VertexBuffer,
        VertexComponents,
    },
};

use super::effect_tasks::{integer, number, property, text};

const CUBOID_EMITTER_TYPE: &str = "长方体";
const CYLINDER_EMITTER_TYPE: &str = "圆柱体";
const MAX_PARTICLES_LIMIT: i32 = 4096;
pub(crate) const GRAVITATE_EPS: f32 = 1e-4;

pub use fileformats::pal4::eft::EftEmitterShape as EmitterShape;

pub(crate) use super::random::next_effect_rand;

pub(crate) fn sample_particle_scalar(base: f32, bias: f32, draw: u32) -> f32 {
    draw as f32 * (bias - -bias) * (1.0 / 32767.) + base - bias
}

pub(crate) fn eft_color_bytes(color: [f32; 4]) -> [u8; 4] {
    color.map(|c| {
        let integer = (c * 255.0 + 0.5).trunc();
        if (i32::MIN as f32..2147483648.0).contains(&integer) {
            integer as i32 as u8
        } else {
            // Masked x87 FISTP invalid conversion produces 0x80000000.
            0
        }
    })
}

pub(crate) fn sample_particle_ramp<const N: usize>(
    start: [f32; N],
    end: [f32; N],
    start_bias: [f32; N],
    end_bias: [f32; N],
    life: f32,
    mut next_rand: impl FnMut() -> u32,
) -> ([f32; N], [f32; N]) {
    // Unlike the scalar sampler, the native ramp adds the negative bias first.
    let mut sample =
        |base: f32, bias: f32| next_rand() as f32 * (bias - -bias) * (1.0 / 32767.) - bias + base;
    let start: [f32; N] = std::array::from_fn(|i| sample(start[i], start_bias[i]));
    let end: [f32; N] = std::array::from_fn(|i| sample(end[i], end_bias[i]));
    let inverse_life = 1. / life;
    let rate = std::array::from_fn(|i| (end[i] - start[i]) * inverse_life);
    (start, rate)
}

pub(crate) fn particle_ramp_color(start: [f32; 4], rate: [f32; 4], age: f32) -> [f32; 4] {
    std::array::from_fn(|i| start[i] + rate[i] * age)
}

pub(crate) fn particle_ramp_size(start: [f32; 2], rate: [f32; 2], age: f32) -> [f32; 2] {
    std::array::from_fn(|i| start[i] + rate[i] * age)
}

pub(crate) fn sample_particle_rotation(
    start: f32,
    end: f32,
    start_bias: f32,
    end_bias: f32,
    mut next_rand: impl FnMut() -> u32,
) -> (f32, f32) {
    let start = sample_particle_scalar(start, start_bias, next_rand());
    let end = sample_particle_scalar(end, end_bias, next_rand());
    (start, end - start)
}

pub(crate) fn sample_particle_position(
    shape: EmitterShape,
    size: [f32; 3],
    mut next_rand: impl FnMut() -> u32,
) -> Vec3 {
    let span = |low: f32, high: f32, draw: u32| draw as f32 * (high - low) * (1.0 / 32767.) + low;
    match shape {
        EmitterShape::Cuboid => {
            // Native samples Size_x -> X, Size_y -> Z, then Size_z -> Y.
            let x = span(size[0] * -0.5, size[0] * 0.5, next_rand());
            let z = span(size[1] * -0.5, size[1] * 0.5, next_rand());
            let y = span(size[2] * -0.5, size[2] * 0.5, next_rand());
            Vec3::new(x, y, z)
        }
        EmitterShape::Cylinder => {
            // Native stores angle first and samples X/Z radii independently.
            let angle = f64::from(next_rand() as f32 * f32::from_bits(0x3949116c));
            let x =
                (f64::from(span(size[0] * 0.5, size[1] * 0.5, next_rand())) * angle.sin()) as f32;
            let z =
                (f64::from(span(size[0] * 0.5, size[1] * 0.5, next_rand())) * angle.cos()) as f32;
            let y = span(size[2] * -0.5, size[2] * 0.5, next_rand());
            Vec3::new(x, y, z)
        }
        EmitterShape::Sphere => loop {
            let component = |draw: u32| draw as f32 * (2.0 / 32767.) - 1.;
            let x = component(next_rand());
            let y = component(next_rand());
            let z = component(next_rand());
            if (z * z + y * y) + x * x <= 1. {
                return Vec3::new(x * size[0] * 0.5, y * size[0] * 0.5, z * size[0] * 0.5);
            }
        },
    }
}

fn eft_direction_sqrt(direction: Vec3, inverse: bool) -> f32 {
    let squared = ((direction.x as f64 * direction.x as f64
        + direction.y as f64 * direction.y as f64)
        + direction.z as f64 * direction.z as f64) as f32;
    eft_table_sqrt(squared, inverse)
}

fn eft_table_sqrt(squared: f32, inverse: bool) -> f32 {
    if squared == 0.0 {
        return 0.0;
    }

    // Both RenderWare tables use the same rounded index, with opposite exponent adjustments.
    let rounded = squared.to_bits().wrapping_add(0x800);
    let index = (rounded >> 12) & 0xfff;
    let low_exponent = index >= 0x800;
    let sample = if low_exponent {
        0x3f800000 + ((index - 0x800) << 12)
    } else {
        0x40000000 + (index << 12)
    };
    let root = f64::from(f32::from_bits(sample)).sqrt();
    let (value, exponent) = if inverse {
        ((1.0 / root) as f32, !rounded)
    } else {
        (root as f32, rounded)
    };
    let offset = if low_exponent == inverse {
        0x20000000
    } else {
        0x1fc00000
    };
    let entry = value.to_bits().wrapping_sub(offset);
    f32::from_bits(entry.wrapping_add((exponent >> 1) & 0x3fc00000))
}

pub(crate) fn eft_direction_length(direction: Vec3) -> f32 {
    eft_direction_sqrt(direction, false)
}

pub(crate) fn eft_length_from_squared(squared: f32) -> f32 {
    eft_table_sqrt(squared, false)
}

pub(crate) fn normalize_eft_direction(direction: Vec3) -> Vec3 {
    let inverse = eft_direction_sqrt(direction, true);
    Vec3::new(
        direction.x * inverse,
        direction.y * inverse,
        direction.z * inverse,
    )
}

pub(crate) fn normalize_eft_direction_rounded(direction: Vec3) -> Vec3 {
    Vec3::scalar_mul(eft_table_sqrt(direction.norm2(), true), &direction)
}

pub(crate) fn apply_particle_gravitate(pos: &mut Vec3, target: Vec3, distance: f32) {
    let dir = normalize_eft_direction_rounded(Vec3::sub(&target, pos));
    *pos = Vec3::add(pos, &Vec3::scalar_mul(distance, &dir));
}

#[derive(Default)]
pub(crate) struct ParticleEmissionControl {
    stopped: bool,
    decrease: Option<(i32, i32)>,
    next_gap: Option<f32>,
    allocated_slots: usize,
}

impl ParticleEmissionControl {
    pub(crate) fn next_gap(&self) -> f32 {
        self.next_gap.unwrap_or(0.)
    }

    pub(crate) fn sample_next_gap(&mut self, base: f32, bias: f32, seed: &mut u32) {
        self.next_gap = Some(sample_particle_scalar(base, bias, next_effect_rand(seed)));
    }

    pub(crate) fn reset(&mut self) {
        let next_gap = self.next_gap;
        let allocated_slots = self.allocated_slots;
        *self = Self {
            next_gap,
            allocated_slots,
            ..Self::default()
        };
    }

    pub(crate) fn allocate_slots(
        &mut self,
        requested: i32,
        active: impl Iterator<Item = usize>,
    ) -> Vec<usize> {
        let mut active = active.peekable();
        let mut births = Vec::new();
        for slot in 0..self.allocated_slots {
            if active.peek() == Some(&slot) {
                active.next();
                continue;
            }
            births.push(slot);
            // Native initializes a reusable slot before testing the count.
            if births.len() as i64 >= requested as i64 {
                return births;
            }
        }
        while (births.len() as i64) < requested as i64 {
            births.push(self.allocated_slots);
            self.allocated_slots += 1;
        }
        births
    }

    pub(crate) fn apply_task(&mut self, decress: bool, incress: bool, time: f32, max_prt: usize) {
        if !decress {
            self.stopped = true;
        } else if incress {
            // Native 0x613d30 clears decrease here; the traced standard-emitter
            // update paths do not consume its additional increase bookkeeping.
            self.decrease = None;
        } else {
            let rate = (max_prt as f64 / f64::from(time)) as f32;
            self.decrease = Some((max_prt as i32, native_ftol_i32(f64::from(rate))));
        }
    }

    pub(crate) fn is_emitting(&self) -> bool {
        !self.stopped
    }

    pub(crate) fn current_limit(&self, max_prt: usize) -> i32 {
        self.decrease.map_or(max_prt as i32, |(limit, _)| limit)
    }

    pub(crate) fn emission_limit(&mut self, max_prt: usize, dt: f64) -> usize {
        if self.stopped {
            return 0;
        }
        let current = self.current_limit(max_prt).max(0) as usize;
        if let Some((limit, rate)) = &mut self.decrease {
            // Both native burst paths round the product and difference before truncation.
            let drop = (f64::from(*rate) * dt) as f32;
            let next = (f64::from(*limit) - f64::from(drop)) as f32;
            *limit = native_ftol_i32(f64::from(next)).max(0);
        }
        current
    }
}

pub(crate) fn sample_particle_burst(base: i32, bias: i32, seed: &mut u32) -> i32 {
    let low = bias.min(bias.wrapping_neg());
    let high = bias.max(bias.wrapping_neg());
    let offset = if low == high {
        low
    } else {
        let span = high.wrapping_sub(low).wrapping_add(1);
        (next_effect_rand(seed) as i32)
            .wrapping_rem(span)
            .wrapping_add(low)
    };
    base.wrapping_add(offset)
}

pub(crate) fn native_ftol_i32(value: f64) -> i32 {
    // __ftol at 0x67441c returns the low 32 bits of an x87 signed-qword
    // conversion. Invalid conversions produce 0x8000000000000000.
    const LIMIT: f64 = 9223372036854775808.0;
    if (-LIMIT..LIMIT).contains(&value) {
        (value as i64) as i32
    } else {
        0
    }
}

#[derive(Clone, Debug)]
pub struct ParticleDefinition {
    pub label: String,
    pub emitter_shape: EmitterShape,
    pub additive: bool,
    pub position: Vec3,
    pub rotate_deg: [f32; 3],
    pub scale: [f32; 3],
    pub texture_path: PathBuf,
    pub max_prt: usize,
    pub box_size: [f32; 3],
    pub emit_gap: f32,
    pub prt_emit: i32,
    pub prt_emit_bias: i32,
    pub prt_life: f32,
    pub prt_life_bias: f32,
    pub init_dir: Vec3,
    pub init_dir_bias: Vec3,
    pub init_vel: f32,
    pub init_vel_bias: f32,
    pub gravity: f32,
    pub gravitate: f32,
    pub gravitate_pos: Vec3,
    pub rot2d: f32,
    pub rot2d_gradual: bool,
    pub start_rot2d: f32,
    pub start_rot2d_bias: f32,
    pub end_rot2d: f32,
    pub end_rot2d_bias: f32,
    pub start_size: [f32; 2],
    pub end_size: [f32; 2],
    pub start_color: [u8; 4],
    pub end_color: [u8; 4],
}

impl ParticleDefinition {
    pub fn from_node(node: &Pal4Node) -> Option<Self> {
        const KEYS: &[&str] = &[
            "Attr_Class_Name",
            "Attr_Label",
            "Attr_PreRender_Time",
            "Attr_PrtSize_x",
            "Attr_PrtSize_y",
            "Attr_Prt_2DRotate",
            "Attr_Prt_2DRotateGradual",
            "Attr_Prt_AlphaBlend_Dest",
            "Attr_Prt_AlphaBlend_Src",
            "Attr_Prt_AlphaBlend_off",
            "Attr_Prt_Alpha_AutoGradual",
            "Attr_Prt_Atomic_Position_x",
            "Attr_Prt_Atomic_Position_y",
            "Attr_Prt_Atomic_Position_z",
            "Attr_Prt_Atomic_Rotate_x",
            "Attr_Prt_Atomic_Rotate_y",
            "Attr_Prt_Atomic_Rotate_z",
            "Attr_Prt_Atomic_Scale_x",
            "Attr_Prt_Atomic_Scale_y",
            "Attr_Prt_Atomic_Scale_z",
            "Attr_Prt_Axis_FacePoint",
            "Attr_Prt_Axis_XZ",
            "Attr_Prt_ColorGradual",
            "Attr_Prt_Color_Alpha",
            "Attr_Prt_Color_Blue",
            "Attr_Prt_Color_Green",
            "Attr_Prt_Color_Red",
            "Attr_Prt_EmitGap",
            "Attr_Prt_EmitGap_Bias",
            "Attr_Prt_EmitterType",
            "Attr_Prt_End2DRotate",
            "Attr_Prt_End2DRotateBias",
            "Attr_Prt_EndColBias_Alpha",
            "Attr_Prt_EndColBias_Blue",
            "Attr_Prt_EndColBias_Green",
            "Attr_Prt_EndColBias_Red",
            "Attr_Prt_EndCol_Alpha",
            "Attr_Prt_EndCol_Blue",
            "Attr_Prt_EndCol_Green",
            "Attr_Prt_EndCol_Red",
            "Attr_Prt_EndSizeBias_x",
            "Attr_Prt_EndSizeBias_y",
            "Attr_Prt_EndSize_x",
            "Attr_Prt_EndSize_y",
            "Attr_Prt_Force_x",
            "Attr_Prt_Force_y",
            "Attr_Prt_Force_z",
            "Attr_Prt_Gravitate",
            "Attr_Prt_Gravitate_Pos_x",
            "Attr_Prt_Gravitate_Pos_y",
            "Attr_Prt_Gravitate_Pos_z",
            "Attr_Prt_InitDir_Bias_x",
            "Attr_Prt_InitDir_Bias_y",
            "Attr_Prt_InitDir_Bias_z",
            "Attr_Prt_InitDir_x",
            "Attr_Prt_InitDir_y",
            "Attr_Prt_InitDir_z",
            "Attr_Prt_InitVel",
            "Attr_Prt_Is_Billboard",
            "Attr_Prt_Is_Point",
            "Attr_Prt_MaxPrt",
            "Attr_Prt_PrtEmit",
            "Attr_Prt_PrtEmit_Bias",
            "Attr_Prt_PrtLife",
            "Attr_Prt_PrtLife_Bias",
            "Attr_Prt_SizeGradual",
            "Attr_Prt_Size_x",
            "Attr_Prt_Size_y",
            "Attr_Prt_Size_z",
            "Attr_Prt_Start2DRotate",
            "Attr_Prt_Start2DRotateBias",
            "Attr_Prt_StartColBias_Alpha",
            "Attr_Prt_StartColBias_Blue",
            "Attr_Prt_StartColBias_Green",
            "Attr_Prt_StartColBias_Red",
            "Attr_Prt_StartCol_Alpha",
            "Attr_Prt_StartCol_Blue",
            "Attr_Prt_StartCol_Green",
            "Attr_Prt_StartCol_Red",
            "Attr_Prt_StartSizeBias_x",
            "Attr_Prt_StartSizeBias_y",
            "Attr_Prt_StartSize_x",
            "Attr_Prt_StartSize_y",
            "Attr_Prt_Texture",
            "Attr_Prt_Use_AlphaBlend",
            "Attr_Prt_initVel_Bias",
            "Attr_Prt_uv_u0",
            "Attr_Prt_uv_u1",
            "Attr_Prt_uv_v0",
            "Attr_Prt_uv_v1",
            "Attr_Render_BeforeClump",
        ];
        const OPTIONAL_KEYS: &[&str] = &[
            "Attr_Prt_Strip",
            "Attr_Prt_Strip_Twice",
            "Attr_prt_Inherit_Frame",
        ];
        let optional_count = OPTIONAL_KEYS
            .iter()
            .filter(|key| property(node, key).is_some())
            .count();
        if node.name != "RtkPrtStdAtomicObject"
            || !node.children.is_empty()
            || node.properties.len() != KEYS.len() + optional_count
            || KEYS.iter().any(|key| property(node, key).is_none())
            || text(node, "Attr_Class_Name")? != "RtkPrtStdAtomicObject"
        {
            return None;
        }
        if property(node, "Attr_Prt_Strip").is_some() && integer(node, "Attr_Prt_Strip")? != 0 {
            return None;
        }
        if property(node, "Attr_Prt_Strip_Twice").is_some()
            && !matches!(integer(node, "Attr_Prt_Strip_Twice")?, 0 | 1)
        {
            return None;
        }
        if property(node, "Attr_prt_Inherit_Frame").is_some()
            && integer(node, "Attr_prt_Inherit_Frame")? != 0
        {
            return None;
        }
        let emitter_shape = match gbk_text(node, "Attr_Prt_EmitterType")?.as_str() {
            CUBOID_EMITTER_TYPE => EmitterShape::Cuboid,
            CYLINDER_EMITTER_TYPE => EmitterShape::Cylinder,
            _ => return None,
        };
        let label = text(node, "Attr_Label")?;
        if label.is_empty() {
            return None;
        }
        for key in [
            "Attr_Prt_Is_Billboard",
            "Attr_Prt_Is_Point",
            "Attr_Prt_Axis_FacePoint",
            "Attr_Prt_Alpha_AutoGradual",
            "Attr_Render_BeforeClump",
            "Attr_Prt_StartColBias_Red",
            "Attr_Prt_StartColBias_Green",
            "Attr_Prt_StartColBias_Blue",
            "Attr_Prt_StartColBias_Alpha",
            "Attr_Prt_EndColBias_Red",
            "Attr_Prt_EndColBias_Green",
            "Attr_Prt_EndColBias_Blue",
            "Attr_Prt_EndColBias_Alpha",
        ] {
            if integer(node, key)? != 0 {
                return None;
            }
        }
        if !matches!(integer(node, "Attr_Prt_Axis_XZ")?, 0 | 1) {
            return None;
        }
        // Native 0x644330 maps AlphaBlend_off > 0 to standard AlphaBlend
        // (SRC_ALPHA / INV_SRC_ALPHA) and <= 0 to additive (SRC_ALPHA / ONE).
        let additive = match integer(node, "Attr_Prt_AlphaBlend_off")? {
            0 => true,
            1 => false,
            _ => return None,
        };
        if integer(node, "Attr_Prt_ColorGradual")? != 1
            || integer(node, "Attr_Prt_SizeGradual")? != 1
        {
            return None;
        }
        let rot2d_gradual = match integer(node, "Attr_Prt_2DRotateGradual")? {
            0 => false,
            1 => true,
            _ => return None,
        };
        // Validate types on properties that native ignores or uses only when
        // gradual flags are off so malformed nodes still fail closed.
        for key in [
            "Attr_Prt_Use_AlphaBlend",
            "Attr_Prt_AlphaBlend_Src",
            "Attr_Prt_AlphaBlend_Dest",
        ] {
            integer(node, key)?;
        }
        for key in [
            "Attr_Prt_Color_Red",
            "Attr_Prt_Color_Green",
            "Attr_Prt_Color_Blue",
            "Attr_Prt_Color_Alpha",
        ] {
            u8::try_from(integer(node, key)?).ok()?;
        }
        for key in ["Attr_PrtSize_x", "Attr_PrtSize_y"] {
            number(node, key)?;
        }
        for key in [
            "Attr_PreRender_Time",
            "Attr_Prt_EmitGap_Bias",
            "Attr_Prt_Force_y",
            "Attr_Prt_Force_z",
            "Attr_Prt_StartSizeBias_x",
            "Attr_Prt_StartSizeBias_y",
            "Attr_Prt_EndSizeBias_x",
            "Attr_Prt_EndSizeBias_y",
            "Attr_Prt_uv_u0",
            "Attr_Prt_uv_v0",
        ] {
            if number(node, key)? != 0. {
                return None;
            }
        }
        // Native 0x612317..0x61239f stores Force_x as scalar gravity (+0xf0) and
        // discards Force_y/Force_z; update (0x6451ee) subtracts gravity * dt from vel.y.
        let gravity = number(node, "Attr_Prt_Force_x")?;
        if number(node, "Attr_Prt_uv_u1")? != 1. || number(node, "Attr_Prt_uv_v1")? != 1. {
            return None;
        }
        let max_prt = integer(node, "Attr_Prt_MaxPrt")?;
        let prt_emit = integer(node, "Attr_Prt_PrtEmit")?;
        let prt_emit_bias = integer(node, "Attr_Prt_PrtEmit_Bias")?;
        if !(1..=MAX_PARTICLES_LIMIT).contains(&max_prt) || prt_emit < 0 || prt_emit_bias < 0 {
            return None;
        }
        let emit_gap = number(node, "Attr_Prt_EmitGap")?;
        let prt_life = number(node, "Attr_Prt_PrtLife")?;
        let prt_life_bias = number(node, "Attr_Prt_PrtLife_Bias")?;
        if emit_gap < 0. || prt_life <= 0. || prt_life_bias < 0. || prt_life - prt_life_bias <= 0. {
            return None;
        }
        let position = Vec3::new(
            number(node, "Attr_Prt_Atomic_Position_x")?,
            number(node, "Attr_Prt_Atomic_Position_y")?,
            number(node, "Attr_Prt_Atomic_Position_z")?,
        );
        let rotate_deg = [
            number(node, "Attr_Prt_Atomic_Rotate_x")?,
            number(node, "Attr_Prt_Atomic_Rotate_y")?,
            number(node, "Attr_Prt_Atomic_Rotate_z")?,
        ];
        let scale = [
            number(node, "Attr_Prt_Atomic_Scale_x")?,
            number(node, "Attr_Prt_Atomic_Scale_y")?,
            number(node, "Attr_Prt_Atomic_Scale_z")?,
        ];
        if scale.iter().any(|value| *value <= 0.) {
            return None;
        }
        let box_size = [
            number(node, "Attr_Prt_Size_x")?,
            number(node, "Attr_Prt_Size_y")?,
            number(node, "Attr_Prt_Size_z")?,
        ];
        if box_size.iter().any(|value| *value < 0.) {
            return None;
        }
        let init_dir = Vec3::new(
            number(node, "Attr_Prt_InitDir_x")?,
            number(node, "Attr_Prt_InitDir_y")?,
            number(node, "Attr_Prt_InitDir_z")?,
        );
        let init_dir_bias = Vec3::new(
            number(node, "Attr_Prt_InitDir_Bias_x")?,
            number(node, "Attr_Prt_InitDir_Bias_y")?,
            number(node, "Attr_Prt_InitDir_Bias_z")?,
        );
        if init_dir_bias.x < 0. || init_dir_bias.y < 0. || init_dir_bias.z < 0. {
            return None;
        }
        let init_vel = number(node, "Attr_Prt_InitVel")?;
        let init_vel_bias = number(node, "Attr_Prt_initVel_Bias")?;
        if init_vel_bias < 0. {
            return None;
        }
        let gravitate = number(node, "Attr_Prt_Gravitate")?;
        let gravitate_pos = Vec3::new(
            number(node, "Attr_Prt_Gravitate_Pos_x")?,
            number(node, "Attr_Prt_Gravitate_Pos_y")?,
            number(node, "Attr_Prt_Gravitate_Pos_z")?,
        );
        let rot2d = number(node, "Attr_Prt_2DRotate")?;
        let start_rot2d = number(node, "Attr_Prt_Start2DRotate")?;
        let start_rot2d_bias = number(node, "Attr_Prt_Start2DRotateBias")?;
        let end_rot2d = number(node, "Attr_Prt_End2DRotate")?;
        let end_rot2d_bias = number(node, "Attr_Prt_End2DRotateBias")?;
        if start_rot2d_bias < 0. || end_rot2d_bias < 0. {
            return None;
        }
        let start_size = [
            number(node, "Attr_Prt_StartSize_x")?,
            number(node, "Attr_Prt_StartSize_y")?,
        ];
        let end_size = [
            number(node, "Attr_Prt_EndSize_x")?,
            number(node, "Attr_Prt_EndSize_y")?,
        ];
        if start_size.iter().chain(&end_size).any(|value| *value < 0.) {
            return None;
        }
        let start_color = [
            u8::try_from(integer(node, "Attr_Prt_StartCol_Red")?).ok()?,
            u8::try_from(integer(node, "Attr_Prt_StartCol_Green")?).ok()?,
            u8::try_from(integer(node, "Attr_Prt_StartCol_Blue")?).ok()?,
            u8::try_from(integer(node, "Attr_Prt_StartCol_Alpha")?).ok()?,
        ];
        let end_color = [
            u8::try_from(integer(node, "Attr_Prt_EndCol_Red")?).ok()?,
            u8::try_from(integer(node, "Attr_Prt_EndCol_Green")?).ok()?,
            u8::try_from(integer(node, "Attr_Prt_EndCol_Blue")?).ok()?,
            u8::try_from(integer(node, "Attr_Prt_EndCol_Alpha")?).ok()?,
        ];
        let parts: Vec<_> = text(node, "Attr_Prt_Texture")?.split(['\\', '/']).collect();
        if parts
            .iter()
            .any(|&part| part.is_empty() || part == "." || part == ".." || part.contains(':'))
        {
            return None;
        }
        let texture_path: PathBuf = [std::path::MAIN_SEPARATOR_STR, "gamedata", "effect", "tex"]
            .into_iter()
            .chain(parts)
            .collect();
        let texture_path = texture_path.with_extension("dds");

        Some(Self {
            label: label.into(),
            emitter_shape,
            additive,
            position,
            rotate_deg,
            scale,
            texture_path,
            max_prt: max_prt as usize,
            box_size,
            emit_gap,
            prt_emit,
            prt_emit_bias,
            prt_life,
            prt_life_bias,
            init_dir,
            init_dir_bias,
            init_vel,
            init_vel_bias,
            gravity,
            gravitate,
            gravitate_pos,
            rot2d,
            rot2d_gradual,
            start_rot2d,
            start_rot2d_bias,
            end_rot2d,
            end_rot2d_bias,
            start_size,
            end_size,
            start_color,
            end_color,
        })
    }

    pub fn local_matrix(&self) -> Mat44 {
        particle_emitter_matrix(
            self.position,
            Vec3::new(self.rotate_deg[0], self.rotate_deg[1], self.rotate_deg[2]),
            Vec3::new(self.scale[0], self.scale[1], self.scale[2]),
        )
    }

    pub fn material(&self, texture: Arc<TextureDef>) -> Option<MaterialDef> {
        #[cfg(vita)]
        {
            let _ = texture;
            None
        }
        #[cfg(not(vita))]
        {
            let blend = if self.additive {
                BlendMode::Additive
            } else {
                BlendMode::AlphaBlend
            };
            Some(
                MaterialDef::builder(radiance::rendering::ShaderProgram::Pal4Effect)
                    .debug_name("PAL4 particles")
                    .textures(vec![texture])
                    .params(MaterialParams {
                        alpha_ref: -1.,
                        ..Default::default()
                    })
                    .blend(blend)
                    .depth(DepthMode::TestOnly)
                    .cull(CullMode::None)
                    .build(),
            )
        }
    }
}

#[derive(Clone, Debug)]
pub struct Particle {
    slot: usize,
    pub pos: Vec3,
    pub vel: Vec3,
    pub age: f32,
    pub life: f32,
    pub start_color: [f32; 4],
    pub color_rate: [f32; 4],
    pub color: [f32; 4],
    pub start_size: [f32; 2],
    pub size_rate: [f32; 2],
    pub size: [f32; 2],
    pub rot2d: f32,
    pub rot2d_rate: f32,
}

pub struct ParticleRuntime {
    definition: ParticleDefinition,
    particles: Vec<Particle>,
    visible: bool,
    emission: ParticleEmissionControl,
    emit_accum: f32,
    emit_next: f32,
    rng_state: u32,
    shared_random: Option<Rc<super::random::Pal4CrtRandom>>,
}

impl ParticleRuntime {
    pub fn new(definition: ParticleDefinition, seed: u32) -> Self {
        let emit_next = definition.emit_gap;
        Self {
            definition,
            particles: Vec::new(),
            visible: false,
            emission: ParticleEmissionControl::default(),
            emit_accum: emit_next,
            emit_next,
            rng_state: seed,
            shared_random: None,
        }
    }

    pub(crate) fn new_shared(
        definition: ParticleDefinition,
        random: Rc<super::random::Pal4CrtRandom>,
        reuse_emitter: bool,
    ) -> Self {
        if !reuse_emitter {
            random.construct_emitter();
        }
        let mut runtime = Self::new(definition, 1);
        runtime.shared_random = Some(random);
        runtime
    }

    pub fn definition(&self) -> &ParticleDefinition {
        &self.definition
    }

    pub fn particles(&self) -> &[Particle] {
        &self.particles
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn show(&mut self) {
        self.visible = true;
    }

    pub fn hide(&mut self) {
        self.visible = false;
    }

    pub fn current_limit(&self) -> i32 {
        self.emission.current_limit(self.definition.max_prt)
    }

    pub fn decrease(&mut self, time: f32) {
        self.emission
            .apply_task(true, false, time, self.definition.max_prt);
    }

    pub(crate) fn stop_emitting(&mut self) {
        self.emission.stopped = true;
    }

    pub fn reset(&mut self) {
        self.particles.clear();
        self.emission.reset();
        self.emit_next = self.emission.next_gap();
        self.emit_accum = self.emit_next;
    }

    pub(super) fn take_released_emission(&mut self) -> ParticleEmissionControl {
        let mut emission = std::mem::take(&mut self.emission);
        emission.reset();
        emission
    }

    pub(super) fn restore_released_emission(&mut self, emission: ParticleEmissionControl) {
        self.emission = emission;
        self.reset();
    }

    pub fn update(&mut self, dt: f32, owner_world: &Mat44) {
        let random = self.shared_random.clone();
        let mut shared_state = random.as_ref().map(|rng| rng.state());
        if let Some(seed) = &shared_state {
            self.rng_state = **seed;
        }
        self.update_particles(dt, owner_world);
        if let Some(seed) = shared_state.as_mut() {
            **seed = self.rng_state;
        }
    }

    fn update_particles(&mut self, dt: f32, owner_world: &Mat44) {
        if !self.visible || !dt.is_finite() || dt < 0. {
            return;
        }
        let ltm = Mat44::multiplied(owner_world, &self.definition.local_matrix());
        let gravitate = self.definition.gravitate;
        let radial_motion = (gravitate.abs() >= GRAVITATE_EPS).then(|| {
            (
                transform_windows_eft_point(&ltm, self.definition.gravitate_pos),
                gravitate * dt,
            )
        });

        if self.emission.is_emitting() {
            self.emit_accum += dt;
            if self.emit_accum >= self.emit_next {
                self.emit_accum = 0.;
                self.emission
                    .sample_next_gap(self.definition.emit_gap, 0., &mut self.rng_state);
                self.emit_next = self.emission.next_gap();
                let limit = self
                    .emission
                    .emission_limit(self.definition.max_prt, dt.into());
                if self.particles.len() < limit {
                    let burst = sample_particle_burst(
                        self.definition.prt_emit,
                        self.definition.prt_emit_bias,
                        &mut self.rng_state,
                    );
                    let slots = self.emission.allocate_slots(
                        burst.min((limit - self.particles.len()) as i32),
                        self.particles.iter().map(|p| p.slot),
                    );
                    for slot in slots {
                        let particle = self.init_particle(&ltm, slot);
                        let index = self
                            .particles
                            .binary_search_by_key(&slot, |p| p.slot)
                            .unwrap_err();
                        self.particles.insert(index, particle);
                    }
                }
            }
        }

        self.particles.retain_mut(|particle| {
            particle.age += dt;
            if particle.age >= particle.life {
                return false;
            }
            let step = transform_vector(
                &ltm,
                Vec3::new(
                    particle.vel.x * dt,
                    particle.vel.y * dt,
                    particle.vel.z * dt,
                ),
            );
            particle.pos = Vec3::add(&particle.pos, &step);
            if self.definition.gravity != 0. {
                particle.vel.y -= self.definition.gravity * dt;
            }
            if let Some((target, distance)) = radial_motion {
                apply_particle_gravitate(&mut particle.pos, target, distance);
            }
            particle.rot2d += particle.rot2d_rate * dt;
            particle.color =
                particle_ramp_color(particle.start_color, particle.color_rate, particle.age);
            particle.size =
                particle_ramp_size(particle.start_size, particle.size_rate, particle.age);
            true
        });
    }

    pub fn write_billboard_vertices(
        &self,
        camera_right: Vec3,
        camera_up: Vec3,
        vertices: &mut VertexBuffer,
    ) {
        let max_quads = vertices.count() / 4;
        let active = if self.visible {
            self.particles.len().min(max_quads)
        } else {
            0
        };
        for (i, particle) in self.particles.iter().take(active).enumerate() {
            let (sin, cos) = particle.rot2d.sin_cos();
            let right = Vec3::new(
                cos * camera_right.x + sin * camera_up.x,
                cos * camera_right.y + sin * camera_up.y,
                cos * camera_right.z + sin * camera_up.z,
            );
            let up = Vec3::new(
                -sin * camera_right.x + cos * camera_up.x,
                -sin * camera_right.y + cos * camera_up.y,
                -sin * camera_right.z + cos * camera_up.z,
            );
            let hw = particle.size[0] * 0.5;
            let hh = particle.size[1] * 0.5;
            let corners = [
                (
                    Vec3::new(
                        particle.pos.x - right.x * hw + up.x * hh,
                        particle.pos.y - right.y * hw + up.y * hh,
                        particle.pos.z - right.z * hw + up.z * hh,
                    ),
                    Vec2::new(0., 0.),
                ),
                (
                    Vec3::new(
                        particle.pos.x - right.x * hw - up.x * hh,
                        particle.pos.y - right.y * hw - up.y * hh,
                        particle.pos.z - right.z * hw - up.z * hh,
                    ),
                    Vec2::new(0., 1.),
                ),
                (
                    Vec3::new(
                        particle.pos.x + right.x * hw + up.x * hh,
                        particle.pos.y + right.y * hw + up.y * hh,
                        particle.pos.z + right.z * hw + up.z * hh,
                    ),
                    Vec2::new(1., 0.),
                ),
                (
                    Vec3::new(
                        particle.pos.x + right.x * hw - up.x * hh,
                        particle.pos.y + right.y * hw - up.y * hh,
                        particle.pos.z + right.z * hw - up.z * hh,
                    ),
                    Vec2::new(1., 1.),
                ),
            ];
            let [r, g, b, a] = eft_color_bytes(particle.color);
            let argb = u32::from_be_bytes([a, r, g, b]);
            let base = i * 4;
            for (corner, (pos, uv)) in corners.into_iter().enumerate() {
                let idx = base + corner;
                vertices
                    .set_component(idx, VertexComponents::POSITION, |out: &mut Vec3| *out = pos);
                vertices.set_component(idx, VertexComponents::DIFFUSE_ARGB, |out: &mut u32| {
                    *out = argb
                });
                vertices.set_component(idx, VertexComponents::TEXCOORD, |out: &mut Vec2| *out = uv);
            }
        }
        for idx in (active * 4)..vertices.count() {
            vertices.set_component(idx, VertexComponents::POSITION, |out: &mut Vec3| {
                *out = Vec3::new(0., 0., 0.)
            });
            vertices.set_component(idx, VertexComponents::DIFFUSE_ARGB, |out: &mut u32| {
                *out = 0
            });
            vertices.set_component(idx, VertexComponents::TEXCOORD, |out: &mut Vec2| {
                *out = Vec2::new(0., 0.)
            });
        }
    }

    pub fn build_billboard_mesh(
        &self,
        camera_right: Vec3,
        camera_up: Vec3,
    ) -> (VertexBuffer, Vec<u32>) {
        if !self.visible || self.particles.is_empty() {
            return (
                VertexBuffer::new(
                    VertexComponents::POSITION
                        | VertexComponents::DIFFUSE_ARGB
                        | VertexComponents::TEXCOORD,
                    0,
                ),
                Vec::new(),
            );
        }
        let count = self.particles.len();
        let mut vertices = VertexBuffer::new(
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
            count * 4,
        );
        self.write_billboard_vertices(camera_right, camera_up, &mut vertices);
        let mut indices = Vec::with_capacity(count * 6);
        for i in 0..count {
            let base = (i * 4) as u32;
            indices.extend([0, 1, 2, 1, 3, 2].map(|offset| base + offset));
        }
        (vertices, indices)
    }

    fn init_particle(&mut self, ltm: &Mat44, slot: usize) -> Particle {
        let life = sample_particle_scalar(
            self.definition.prt_life,
            self.definition.prt_life_bias,
            self.next_rand(),
        );
        let speed = sample_particle_scalar(
            self.definition.init_vel,
            self.definition.init_vel_bias,
            self.next_rand(),
        );
        let raw_dir = Vec3::new(
            sample_particle_scalar(
                self.definition.init_dir.x,
                self.definition.init_dir_bias.x,
                self.next_rand(),
            ),
            sample_particle_scalar(
                self.definition.init_dir.y,
                self.definition.init_dir_bias.y,
                self.next_rand(),
            ),
            sample_particle_scalar(
                self.definition.init_dir.z,
                self.definition.init_dir_bias.z,
                self.next_rand(),
            ),
        );
        let dir = normalize_eft_direction_rounded(raw_dir);
        let vel = Vec3::new(dir.x * speed, dir.y * speed, dir.z * speed);

        let local_pos = sample_particle_position(
            self.definition.emitter_shape,
            self.definition.box_size,
            || self.next_rand(),
        );
        let pos = transform_windows_eft_point(ltm, local_pos);

        let (start_color, color_rate) = sample_particle_ramp(
            self.definition.start_color.map(|c| c as f32 * (1. / 255.)),
            self.definition.end_color.map(|c| c as f32 * (1. / 255.)),
            [0.; 4],
            [0.; 4],
            life,
            || self.next_rand(),
        );
        let (start_size, size_rate) = sample_particle_ramp(
            self.definition.start_size,
            self.definition.end_size,
            [0.; 2],
            [0.; 2],
            life,
            || self.next_rand(),
        );

        // Native 0x64716f..0x647210 does not divide (end - start) by life.
        let (rot2d, rot2d_rate) = if self.definition.rot2d_gradual {
            sample_particle_rotation(
                self.definition.start_rot2d,
                self.definition.end_rot2d,
                self.definition.start_rot2d_bias,
                self.definition.end_rot2d_bias,
                || self.next_rand(),
            )
        } else {
            (self.definition.rot2d, 0.)
        };

        Particle {
            slot,
            pos,
            vel,
            age: 0.,
            life,
            start_color,
            color_rate,
            color: start_color,
            start_size,
            size_rate,
            size: start_size,
            rot2d,
            rot2d_rate,
        }
    }

    fn next_rand(&mut self) -> u32 {
        next_effect_rand(&mut self.rng_state)
    }
}

fn gbk_text(node: &Pal4Node, name: &str) -> Option<String> {
    match property(node, name)? {
        Pal4NodeProperty::String(value) => value.value.to_string().ok(),
        _ => None,
    }
}

pub(crate) fn particle_emitter_matrix(position: Vec3, rotate_deg: Vec3, scale: Vec3) -> Mat44 {
    // Native 0x6466c0 builds row-vector S * Rx * Ry * Rz * T.
    let mut local = Transform::new();
    local
        .translate(&position)
        .rotate_axis_angle_local(&Vec3::new(0., 0., 1.), rotate_deg.z.to_radians())
        .rotate_axis_angle_local(&Vec3::new(0., 1., 0.), rotate_deg.y.to_radians())
        .rotate_axis_angle_local(&Vec3::new(1., 0., 0.), rotate_deg.x.to_radians())
        .scale_local(&scale);
    *local.matrix()
}

pub(crate) fn transform_point(mat: &Mat44, v: Vec3) -> Vec3 {
    Vec3::new(
        mat[0][0] * v.x + mat[0][1] * v.y + mat[0][2] * v.z + mat[0][3],
        mat[1][0] * v.x + mat[1][1] * v.y + mat[1][2] * v.z + mat[1][3],
        mat[2][0] * v.x + mat[2][1] * v.y + mat[2][2] * v.z + mat[2][3],
    )
}

pub(crate) fn transform_windows_eft_point(frame: &Mat44, point: Vec3) -> Vec3 {
    // Both Windows SSE point transforms pair translation with the X product.
    let component =
        |row: [f32; 4]| (row[0] * point.x + row[3]) + (row[1] * point.y + row[2] * point.z);
    Vec3::new(
        component(frame[0]),
        component(frame[1]),
        component(frame[2]),
    )
}

pub(crate) fn transform_vector(mat: &Mat44, v: Vec3) -> Vec3 {
    Vec3::new(
        mat[0][0] * v.x + mat[0][1] * v.y + mat[0][2] * v.z,
        mat[1][0] * v.x + mat[1][1] * v.y + mat[1][2] * v.z,
        mat[2][0] * v.x + mat[2][1] * v.y + mat[2][2] * v.z,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::utils::{Pal4NodeProperty as P, Pal4NodePropertyValue as V};

    fn fixture() -> Pal4Node {
        let mut properties: Vec<_> = [
            ("Attr_Prt_2DRotateGradual", 1),
            ("Attr_Prt_AlphaBlend_Dest", 2),
            ("Attr_Prt_AlphaBlend_Src", 5),
            ("Attr_Prt_AlphaBlend_off", 1),
            ("Attr_Prt_Alpha_AutoGradual", 0),
            ("Attr_Prt_Axis_FacePoint", 0),
            ("Attr_Prt_Axis_XZ", 0),
            ("Attr_Prt_ColorGradual", 1),
            ("Attr_Prt_Color_Alpha", 255),
            ("Attr_Prt_Color_Blue", 255),
            ("Attr_Prt_Color_Green", 255),
            ("Attr_Prt_Color_Red", 255),
            ("Attr_Prt_EndColBias_Alpha", 0),
            ("Attr_Prt_EndColBias_Blue", 0),
            ("Attr_Prt_EndColBias_Green", 0),
            ("Attr_Prt_EndColBias_Red", 0),
            ("Attr_Prt_EndCol_Alpha", 0),
            ("Attr_Prt_EndCol_Blue", 148),
            ("Attr_Prt_EndCol_Green", 181),
            ("Attr_Prt_EndCol_Red", 218),
            ("Attr_Prt_Is_Billboard", 0),
            ("Attr_Prt_Is_Point", 0),
            ("Attr_Prt_MaxPrt", 100),
            ("Attr_Prt_PrtEmit", 10),
            ("Attr_Prt_PrtEmit_Bias", 0),
            ("Attr_Prt_SizeGradual", 1),
            ("Attr_Prt_StartColBias_Alpha", 0),
            ("Attr_Prt_StartColBias_Blue", 0),
            ("Attr_Prt_StartColBias_Green", 0),
            ("Attr_Prt_StartColBias_Red", 0),
            ("Attr_Prt_StartCol_Alpha", 255),
            ("Attr_Prt_StartCol_Blue", 139),
            ("Attr_Prt_StartCol_Green", 197),
            ("Attr_Prt_StartCol_Red", 218),
            ("Attr_Prt_Use_AlphaBlend", 1),
            ("Attr_Render_BeforeClump", 0),
        ]
        .map(|(name, value)| {
            P::Int(V {
                name: name.into(),
                value,
            })
        })
        .into();
        properties.extend(
            [
                ("Attr_PreRender_Time", 0.),
                ("Attr_PrtSize_x", 4.),
                ("Attr_PrtSize_y", 4.),
                ("Attr_Prt_2DRotate", 0.),
                ("Attr_Prt_Atomic_Position_x", 0.),
                ("Attr_Prt_Atomic_Position_y", 0.),
                ("Attr_Prt_Atomic_Position_z", 0.),
                ("Attr_Prt_Atomic_Rotate_x", 0.),
                ("Attr_Prt_Atomic_Rotate_y", 0.),
                ("Attr_Prt_Atomic_Rotate_z", 0.),
                ("Attr_Prt_Atomic_Scale_x", 1.),
                ("Attr_Prt_Atomic_Scale_y", 1.),
                ("Attr_Prt_Atomic_Scale_z", 1.),
                ("Attr_Prt_EmitGap", 0.5),
                ("Attr_Prt_EmitGap_Bias", 0.),
                ("Attr_Prt_End2DRotate", 0.1),
                ("Attr_Prt_End2DRotateBias", 0.),
                ("Attr_Prt_EndSizeBias_x", 0.),
                ("Attr_Prt_EndSizeBias_y", 0.),
                ("Attr_Prt_EndSize_x", 16.),
                ("Attr_Prt_EndSize_y", 16.),
                ("Attr_Prt_Force_x", 0.),
                ("Attr_Prt_Force_y", 0.),
                ("Attr_Prt_Force_z", 0.),
                ("Attr_Prt_Gravitate", 0.),
                ("Attr_Prt_Gravitate_Pos_x", 0.),
                ("Attr_Prt_Gravitate_Pos_y", 0.),
                ("Attr_Prt_Gravitate_Pos_z", 0.),
                ("Attr_Prt_InitDir_Bias_x", 0.),
                ("Attr_Prt_InitDir_Bias_y", 0.),
                ("Attr_Prt_InitDir_Bias_z", 0.),
                ("Attr_Prt_InitDir_x", 0.),
                ("Attr_Prt_InitDir_y", 1.),
                ("Attr_Prt_InitDir_z", 0.),
                ("Attr_Prt_InitVel", 10.),
                ("Attr_Prt_PrtLife", 2.),
                ("Attr_Prt_PrtLife_Bias", 0.),
                ("Attr_Prt_Size_x", 2.),
                ("Attr_Prt_Size_y", 30.),
                ("Attr_Prt_Size_z", 6.),
                ("Attr_Prt_Start2DRotate", 0.5),
                ("Attr_Prt_Start2DRotateBias", 0.),
                ("Attr_Prt_StartSizeBias_x", 0.),
                ("Attr_Prt_StartSizeBias_y", 0.),
                ("Attr_Prt_StartSize_x", 4.),
                ("Attr_Prt_StartSize_y", 8.),
                ("Attr_Prt_initVel_Bias", 0.),
                ("Attr_Prt_uv_u0", 0.),
                ("Attr_Prt_uv_u1", 1.),
                ("Attr_Prt_uv_v0", 0.),
                ("Attr_Prt_uv_v1", 1.),
            ]
            .map(|(name, value)| {
                P::Float(V {
                    name: name.into(),
                    value,
                })
            }),
        );
        properties.extend(
            [
                ("Attr_Class_Name", "RtkPrtStdAtomicObject"),
                ("Attr_Label", "P_01"),
                ("Attr_Prt_Texture", "HY\\smoke 1.png"),
            ]
            .map(|(name, value)| {
                P::String(V {
                    name: name.into(),
                    value: value.into(),
                })
            }),
        );
        properties.push(P::String(V {
            name: "Attr_Prt_EmitterType".into(),
            value: fileformats::utils::SizedString::from_bytes(
                b"\xb3\xa4\xb7\xbd\xcc\xe5".to_vec(),
            ),
        }));
        Pal4Node {
            name: "RtkPrtStdAtomicObject".into(),
            property_count: properties.len() as u32,
            properties,
            children_count: 0,
            children: vec![],
        }
    }

    fn set_prop(node: &mut Pal4Node, name: &str, value: f32) {
        let prop = node
            .properties
            .iter_mut()
            .find(|p| *p.name() == name)
            .unwrap();
        match prop {
            P::Int(p) => p.value = value as i32,
            P::Float(p) => p.value = value,
            _ => unreachable!(),
        }
    }

    #[test]
    fn world_particles_share_native_birth_draw_order_with_script_random() {
        let mut node = fixture();
        set_prop(&mut node, "Attr_Prt_PrtEmit", 1.);
        set_prop(&mut node, "Attr_Prt_PrtLife_Bias", 1.);
        let definition = ParticleDefinition::from_node(&node).unwrap();
        let random = Rc::new(super::super::random::Pal4CrtRandom::new());
        random.set_seed_override(Some(1));
        let mut first = ParticleRuntime::new_shared(definition.clone(), random.clone(), false);
        let mut second = ParticleRuntime::new_shared(definition, random.clone(), false);
        first.show();
        second.show();
        first.update(0., &Mat44::new_identity());
        assert_eq!(first.particles.len(), 1);
        assert_eq!(first.particles[0].life.to_bits(), 0x40082390);
        let mut expected = 1;
        // Gap, life, speed, XYZ, cuboid X/Z/Y, RGBA endpoints, sizes, angles.
        for _ in 0..23 {
            next_effect_rand(&mut expected);
        }
        assert_eq!(*random.state(), expected);
        let script_draw = next_effect_rand(&mut expected) as i32;
        assert_eq!(random.script_integer(0, 1000), script_draw % 1000);
        second.update(0., &Mat44::new_identity());
        for _ in 0..23 {
            next_effect_rand(&mut expected);
        }
        assert_eq!(*random.state(), expected);
        first.reset();
        assert_eq!(*random.state(), expected);
        let _third = ParticleRuntime::new_shared(first.definition.clone(), random.clone(), false);
        assert_eq!(random.script_integer(0, 1000), 41);
    }

    #[test]
    fn native_particle_frame_preserves_euler_order_translation_and_signed_scale() {
        let frame = particle_emitter_matrix(
            Vec3::new(10., 20., 30.),
            Vec3::new(30., 45., 60.),
            Vec3::new(2., -3., 4.),
        );
        let expected = [
            [0.707106769, 1.719669938, 2.956795692, 10.],
            [1.224744916, -2.217596769, 1.121320367, 20.],
            [-1.414213538, -1.060660124, 2.449489594, 30.],
        ];
        for row in 0..3 {
            for column in 0..4 {
                assert!((frame[row][column] - expected[row][column]).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn sparse_particle_slots_reuse_holes_and_survive_reset() {
        let mut control = ParticleEmissionControl::default();
        assert!(control.allocate_slots(0, [].into_iter()).is_empty());
        assert_eq!(control.allocate_slots(4, [].into_iter()), [0, 1, 2, 3]);
        assert_eq!(control.allocate_slots(3, [0, 2].into_iter()), [1, 3, 4]);
        assert_eq!(control.allocate_slots(0, [0, 2, 3, 4].into_iter()), [1]);
        assert!(control.allocate_slots(-1, (0..5).into_iter()).is_empty());
        control.reset();
        assert_eq!(control.allocate_slots(-3, [].into_iter()), [0]);
        assert_eq!(control.allocate_slots(2, [0].into_iter()), [1, 2]);
    }

    #[test]
    fn native_particle_bursts_sample_signed_inclusive_bias_only_when_nonzero() {
        for bias in [3, -3] {
            let mut seed = 1;
            assert_eq!(sample_particle_burst(5, bias, &mut seed), 8);
            assert_eq!(sample_particle_burst(5, bias, &mut seed), 3);
            assert_eq!(seed, 0xc823f683);
        }
        let mut seed = 1;
        assert_eq!(sample_particle_burst(-3, 0, &mut seed), -3);
        assert_eq!(seed, 1);
        assert_eq!(sample_particle_burst(0, i32::MIN, &mut seed), i32::MIN);
        assert_eq!(seed, 1);
    }

    #[test]
    fn particle_definition_rejects_unverified_modes_and_unsafe_paths() {
        assert!(ParticleDefinition::from_node(&fixture()).is_some());
        for (name, value) in [
            ("Attr_Prt_Is_Billboard", 1.),
            ("Attr_Prt_Is_Point", 1.),
            ("Attr_Prt_Axis_XZ", 2.),
            ("Attr_Prt_Axis_FacePoint", 1.),
            ("Attr_Prt_Alpha_AutoGradual", 1.),
            ("Attr_Render_BeforeClump", 1.),
            ("Attr_Prt_AlphaBlend_off", 2.),
            ("Attr_Prt_ColorGradual", 0.),
            ("Attr_Prt_SizeGradual", 0.),
            ("Attr_Prt_2DRotateGradual", 2.),
            ("Attr_PreRender_Time", 0.5),
            ("Attr_Prt_Force_y", -9.8),
            ("Attr_Prt_MaxPrt", 0.),
            ("Attr_Prt_MaxPrt", 5000.),
            ("Attr_Prt_EmitGap", -0.1),
            ("Attr_Prt_PrtLife", 0.),
            ("Attr_Prt_PrtLife_Bias", 2.),
            ("Attr_Prt_Atomic_Scale_x", 0.),
            ("Attr_Prt_uv_u1", 0.5),
            ("Attr_Prt_StartCol_Red", 256.),
        ] {
            let mut node = fixture();
            set_prop(&mut node, name, value);
            assert!(ParticleDefinition::from_node(&node).is_none(), "{name}");
        }
        for path in ["..\\escape.png", "C:\\file.png", "\\root.png", ""] {
            let mut node = fixture();
            if let P::String(p) = node
                .properties
                .iter_mut()
                .find(|p| *p.name() == "Attr_Prt_Texture")
                .unwrap()
            {
                p.value = path.into();
            }
            assert!(ParticleDefinition::from_node(&node).is_none(), "{path}");
        }
        let mut wrong_emitter = fixture();
        if let P::String(p) = wrong_emitter
            .properties
            .iter_mut()
            .find(|p| *p.name() == "Attr_Prt_EmitterType")
            .unwrap()
        {
            p.value = fileformats::utils::SizedString::from_bytes(b"\xc7\xf2\xcc\xe5".to_vec());
        }
        assert!(ParticleDefinition::from_node(&wrong_emitter).is_none());
    }

    #[test]
    fn cuboid_axes_gradual_rates_gravitate_and_decrease_match_native() {
        let mut node = fixture();
        set_prop(&mut node, "Attr_Prt_PrtEmit", 50.);
        set_prop(&mut node, "Attr_Prt_InitVel", 0.);
        let def = ParticleDefinition::from_node(&node).unwrap();
        let mut runtime = ParticleRuntime::new(def, 1234);
        let identity = Mat44::new_identity();

        // Hidden emitter neither simulates nor emits.
        runtime.update(0.1, &identity);
        assert!(runtime.particles().is_empty());

        runtime.show();
        runtime.update(0., &identity);
        assert_eq!(runtime.particles().len(), 50);

        // Cuboid Size_x=2 -> X in [-1,1], Size_y=30 -> Z in [-15,15], Size_z=6 -> Y in [-3,3].
        let mut max_x = 0f32;
        let mut max_y = 0f32;
        let mut max_z = 0f32;
        for p in runtime.particles() {
            max_x = max_x.max(p.pos.x.abs());
            max_y = max_y.max(p.pos.y.abs());
            max_z = max_z.max(p.pos.z.abs());
        }
        assert!(max_x <= 1.0 + 1e-5);
        assert!(max_y <= 3.0 + 1e-5 && max_y > 1.5);
        assert!(max_z <= 15.0 + 1e-5 && max_z > 8.0);

        // Advance 0.5s: 2DRotateGradual uses (end - start) NOT divided by life (2.0),
        // while ColorGradual and SizeGradual divide by life.
        runtime.update(0.5, &identity);
        let first = &runtime.particles()[0];
        assert!((first.age - 0.5).abs() < 1e-5);
        assert!((first.rot2d - (0.5 + (0.1 - 0.5) * 0.5)).abs() < 1e-5);
        assert!((first.size[0] - (4. + (16. - 4.) / 2. * 0.5)).abs() < 1e-5);
        assert!((first.color[3] - (1. - 0.5 / 2.)).abs() < 1e-5);

        // Radial gravitate pushes particles outward when negative.
        let mut grav_node = fixture();
        set_prop(&mut grav_node, "Attr_Prt_PrtEmit", 1.);
        set_prop(&mut grav_node, "Attr_Prt_InitVel", 0.);
        set_prop(&mut grav_node, "Attr_Prt_Gravitate", -5.);
        set_prop(&mut grav_node, "Attr_Prt_Size_x", 10.);
        set_prop(&mut grav_node, "Attr_Prt_Size_y", 0.);
        set_prop(&mut grav_node, "Attr_Prt_Size_z", 0.);
        let mut grav_rt =
            ParticleRuntime::new(ParticleDefinition::from_node(&grav_node).unwrap(), 7);
        grav_rt.show();
        grav_rt.update(0., &identity);
        let initial_r = grav_rt.particles()[0].pos.x.abs();
        assert!(initial_r > 0.1);
        grav_rt.update(0.2, &identity);
        let later_r = grav_rt.particles()[0].pos.x.abs();
        assert!((later_r - (initial_r + 1.0)).abs() < 1e-4);

        // DecressTask reduces the active emission cap on each emission tick.
        let mut dec_node = fixture();
        set_prop(&mut dec_node, "Attr_Prt_MaxPrt", 100.);
        set_prop(&mut dec_node, "Attr_Prt_PrtEmit", 10.);
        set_prop(&mut dec_node, "Attr_Prt_EmitGap", 0.5);
        let mut dec_rt = ParticleRuntime::new(ParticleDefinition::from_node(&dec_node).unwrap(), 1);
        dec_rt.show();
        dec_rt.decrease(2.0); // rate = 50/sec
        dec_rt.update(0.5, &identity);
        assert_eq!(dec_rt.current_limit(), 75);
        dec_rt.update(0.5, &identity);
        assert_eq!(dec_rt.current_limit(), 50);
    }

    #[test]
    fn decrease_uses_old_cap_and_truncates_fractional_reductions_even_when_full() {
        let mut node = fixture();
        set_prop(&mut node, "Attr_Prt_MaxPrt", 4.);
        set_prop(&mut node, "Attr_Prt_PrtEmit", 4.);
        set_prop(&mut node, "Attr_Prt_EmitGap", 0.125);
        let mut runtime = ParticleRuntime::new(ParticleDefinition::from_node(&node).unwrap(), 1);
        runtime.show();
        runtime.decrease(1.);
        let identity = Mat44::new_identity();
        runtime.update(0.125, &identity);
        assert_eq!(runtime.particles().len(), 4);
        assert_eq!(runtime.current_limit(), 3);
        runtime.update(0.125, &identity);
        assert_eq!(runtime.particles().len(), 4);
        assert_eq!(runtime.current_limit(), 2);
    }

    #[test]
    fn emission_stop_survives_later_controls_until_reset() {
        let mut control = ParticleEmissionControl::default();
        control.apply_task(true, false, 1., 4);
        assert_eq!(control.emission_limit(4, 0.5), 4);
        assert_eq!(control.current_limit(4), 2);
        control.apply_task(false, false, 0., 4);
        assert_eq!(control.current_limit(4), 2);
        assert!(!control.is_emitting());
        control.apply_task(true, false, 1., 4);
        assert_eq!(control.emission_limit(4, 0.5), 0);
        control.apply_task(true, true, 1., 4);
        assert!(!control.is_emitting());
        assert_eq!(control.emission_limit(4, 0.5), 0);
        control = ParticleEmissionControl::default();
        assert_eq!(control.emission_limit(4, 0.5), 4);
    }

    #[test]
    fn decrease_preserves_native_zero_negative_and_truncated_rates() {
        for (time, dt, expected_limit) in [
            (0., 0.25, 4),
            (-1., 0.25, 5),
            (10., 0.25, 4),
            (1., 0.25, 3),
            (0.4, f64::from(0.11_f32), 2),
        ] {
            let mut control = ParticleEmissionControl::default();
            control.apply_task(true, false, time, 4);
            assert_eq!(control.emission_limit(4, dt), 4);
            assert_eq!(control.current_limit(4), expected_limit);
        }
        let mut control = ParticleEmissionControl::default();
        control.apply_task(true, false, 1., 4);
        control.emission_limit(4, 0.5);
        control.apply_task(true, true, 1., 4);
        assert_eq!(control.emission_limit(4, 0.5), 4);
    }

    #[test]
    fn particle_color_and_rotation_samples_match_emulated_original() {
        let draws = [0, 8192, 16384, 32767, 12345, 23456, 3456, 5678];
        let mut draws = draws.into_iter();
        let (start, rate) = sample_particle_ramp(
            [0.2, 0.4, 0.6, 0.8],
            [0.8, 0.6, 0.4, 0.2],
            [0.1, 0.2, 0.3, 0.4],
            [0.4, 0.3, 0.2, 0.1],
            1.2345,
            || draws.next().unwrap(),
        );
        assert_eq!(
            start.map(f32::to_bits),
            [0x3dcccccd, 0x3e999a00, 0x3f199a34, 0x3f99999a]
        );
        assert_eq!(
            rate.map(f32::to_bits),
            [0x3ef96d39, 0x3eb2220a, 0xbe946747, 0xbf5cebf6]
        );
        assert!(draws.next().is_none());
        let mut draws = [12345, 23456].into_iter();
        let (angle, rate) = sample_particle_rotation(0.3, 2.7, 0.4, 0.8, || draws.next().unwrap());
        assert_eq!([angle.to_bits(), rate.to_bits()], [0x3e4e3c06, 0x40360339]);
        assert!(draws.next().is_none());
        let mut seed = 1;
        assert_eq!(
            std::array::from_fn::<_, 5, _>(|_| next_effect_rand(&mut seed)),
            [41, 18467, 6334, 26500, 19169]
        );
    }

    #[test]
    fn constant_particle_rotation_is_an_angle_not_angular_velocity() {
        let mut node = fixture();
        set_prop(&mut node, "Attr_Prt_2DRotateGradual", 0.);
        set_prop(&mut node, "Attr_Prt_2DRotate", 0.7);
        let mut runtime = ParticleRuntime::new(ParticleDefinition::from_node(&node).unwrap(), 1);
        runtime.show();
        for dt in [0., 0.25] {
            runtime.update(dt, &Mat44::new_identity());
            assert!(!runtime.particles().is_empty());
            assert_eq!(runtime.particles()[0].rot2d, 0.7);
        }
    }

    #[test]
    fn particle_lifetime_bias_samples_match_emulated_original() {
        for (base, bias, draw, expected) in [
            (0., 0., 0, 0),
            (0., 1., 0, 0xbf800000),
            (0., 1., 32767, 0x3f800000),
            (0.2, 0.3, 41, 0xbdcb4332),
            (0.1, 0.3, 12345, 0x3cd56810),
            (4., -2., 23456, 0x4048be92),
        ] {
            assert_eq!(sample_particle_scalar(base, bias, draw).to_bits(), expected);
        }
    }

    #[test]
    fn particle_size_biases_and_rates_match_emulated_original() {
        for (start, end, start_bias, end_bias, life, draws, expected) in [
            (
                [4., 8.],
                [0.1, 10.],
                [0.3, 0.7],
                [0.5, 0.9],
                1.2345,
                [12345, 23456, 3456, 5678],
                [0x407b446a, 0x4104d5ba, 0xc05ace8c, 0x3f662069],
            ),
            (
                [20., 60.],
                [0., -10.],
                [2., -4.],
                [3., 1.],
                0.5,
                [0, 32767, 16384, 8192],
                [0x41900000, 0x42600000, 0xc20fffd0, 0xc304fffe],
            ),
        ] {
            let mut draws = draws.into_iter();
            let mut consumed = 0;
            let (start, rate) =
                sample_particle_ramp(start, end, start_bias, end_bias, life, || {
                    consumed += 1;
                    draws.next().unwrap()
                });
            assert_eq!(consumed, 4);
            assert_eq!(
                [
                    start[0].to_bits(),
                    start[1].to_bits(),
                    rate[0].to_bits(),
                    rate[1].to_bits(),
                ],
                expected
            );
        }
        let mut consumed = 0;
        sample_particle_ramp([4.; 2], [0.; 2], [0.; 2], [0.; 2], 1., || {
            consumed += 1;
            0
        });
        assert_eq!(consumed, 4);
    }

    #[test]
    fn particle_spawn_positions_and_draw_counts_match_emulated_original() {
        for (shape, size, draws, expected, count) in [
            (
                EmitterShape::Cuboid,
                [20., 40., 60.],
                vec![0, 16384, 32767],
                [0xc1200000, 0x41f00000, 0x3a200000],
                3,
            ),
            (
                EmitterShape::Cuboid,
                [-20., 40., 0.],
                vec![32767, 0, 12345],
                [0xc1200000, 0, 0xc1a00000],
                3,
            ),
            (
                EmitterShape::Cuboid,
                [0.2, 40., 20.],
                vec![14381, 14189, 28134],
                [0xbc484190, 0x40e5824c, 0xc02b7358],
                3,
            ),
            (
                EmitterShape::Cylinder,
                [20., 60., 10.],
                vec![0, 0, 32767, 0],
                [0, 0xc0a00000, 0x41f00000],
                4,
            ),
            (
                EmitterShape::Cylinder,
                [20., 60., 10.],
                vec![8192, 0, 32767, 32767],
                [0x41200000, 0x40a00000, 0xbabc2400],
                4,
            ),
            (
                EmitterShape::Cylinder,
                [60., 20., -10.],
                vec![12345, 23456, 3456, 5678],
                [0x412f78cc, 0x40511922, 0xc19f7fc1],
                4,
            ),
            (
                EmitterShape::Cylinder,
                [0.2, 40., 0.3],
                vec![3086, 17251, 31969, 24109],
                [0x40bccc35, 0x3d90db88, 0x41819399],
                4,
            ),
            (
                EmitterShape::Sphere,
                [20., 400., 600.],
                vec![32767, 32767, 32767, 10000, 20000, 15000],
                [0xc0795cf4, 0x400d4618, 0xbf582dae],
                6,
            ),
            (
                EmitterShape::Sphere,
                [20., 400., 600.],
                vec![31832, 13494, 21011, 10000, 20000, 15000],
                [0x4116de6d, 0xbfe1bfc2, 0x4034c468],
                3,
            ),
        ] {
            let mut draws = draws.into_iter();
            let mut consumed = 0;
            let result = sample_particle_position(shape, size, || {
                consumed += 1;
                draws.next().unwrap()
            });
            assert_eq!(
                [result.x.to_bits(), result.y.to_bits(), result.z.to_bits()],
                expected
            );
            assert_eq!(consumed, count);
        }
    }

    #[test]
    fn direction_length_matches_emulated_renderware_lookup() {
        for (direction, expected) in [
            (Vec3::new_zeros(), 0),
            (Vec3::new(0.0, 0.0, -150.0), 0x4316036a),
            (Vec3::new(37.125, 14.75, -119.5), 0x42fc0000),
            (Vec3::new(1.0, 2.0, 3.0), 0x406f7751),
        ] {
            assert_eq!(eft_direction_length(direction).to_bits(), expected);
        }
    }

    #[test]
    fn direction_normalization_matches_emulated_default_precision_lookup_outputs() {
        for (direction, expected) in [
            ([0., 0., 0.], [0, 0, 0]),
            ([3., 4., 0.], [0x3f19999a, 0x3f4ccccd, 0]),
            (
                [1.2345, -2.6789, 0.314159],
                [0x3ed50f2e, 0xbf672c1e, 0x3dd8e133],
            ),
            ([0.1, 0.2, 0.3], [0x3e88d4a3, 0x3f08d4a3, 0x3f4d3ef4]),
            ([1e-12, -2e-12, 3e-12], [0x3e88d9a9, 0xbf08d9a9, 0x3f4d467d]),
        ] {
            let result =
                normalize_eft_direction(Vec3::new(direction[0], direction[1], direction[2]));
            assert_eq!(
                [result.x.to_bits(), result.y.to_bits(), result.z.to_bits()],
                expected
            );
        }
    }

    #[test]
    fn particle_birth_velocity_uses_the_runtime_lookup_index() {
        let mut definition = ParticleDefinition::from_node(&fixture()).unwrap();
        definition.init_vel = -3.;
        let [x, y, z] = [0x400a_0cc1, 0x411f_2f99, 0xc0d0_a8e9].map(f32::from_bits);
        definition.init_dir = Vec3::new(x, y, z);
        let mut runtime = ParticleRuntime::new(definition, 1);
        runtime.show();
        runtime.update(0., &Mat44::new_identity());
        let velocity = runtime.particles()[0].vel;
        assert_eq!(
            [velocity.x, velocity.y, velocity.z].map(f32::to_bits),
            [0xbf09_0358, 0xc01d_fd8d, 0x3fcf_17c0]
        );
    }

    #[test]
    fn zero_direction_particles_do_not_gain_an_upward_velocity() {
        let mut node = fixture();
        for axis in ["x", "y", "z"] {
            set_prop(&mut node, &format!("Attr_Prt_InitDir_{axis}"), 0.);
            set_prop(&mut node, &format!("Attr_Prt_InitDir_Bias_{axis}"), 0.);
        }
        set_prop(&mut node, "Attr_Prt_InitVel", 5.);
        let mut runtime = ParticleRuntime::new(ParticleDefinition::from_node(&node).unwrap(), 1);
        runtime.show();
        runtime.update(0., &Mat44::new_identity());
        assert!(!runtime.particles().is_empty());
        for particle in runtime.particles() {
            assert_eq!([particle.vel.x, particle.vel.y, particle.vel.z], [0.; 3]);
        }
    }

    #[test]
    fn bounded_ptank_publishes_native_color_bytes_instead_of_clamping() {
        let mut node = fixture();
        set_prop(&mut node, "Attr_Prt_PrtEmit", 1.);
        let mut runtime = ParticleRuntime::new(ParticleDefinition::from_node(&node).unwrap(), 1);
        runtime.show();
        runtime.update(0., &Mat44::new_identity());
        runtime.particles[0].color = [1.25, -0.25, 0.5, 2.0];
        let (vertices, _) =
            runtime.build_billboard_mesh(Vec3::new(1., 0., 0.), Vec3::new(0., 1., 0.));
        assert_eq!(vertices.count(), 4);
        let offset = vertices
            .layout()
            .get_offset(VertexComponents::DIFFUSE_ARGB)
            .unwrap();
        for vertex in vertices
            .data()
            .chunks_exact(vertices.data().len() / vertices.count())
        {
            assert_eq!(
                u32::from_ne_bytes(vertex[offset..offset + 4].try_into().unwrap()),
                u32::from_be_bytes([254, 63, 193, 128]),
            );
        }
    }

    #[test]
    fn gravity_rounds_before_subtracting_from_velocity() {
        let mut node = fixture();
        set_prop(&mut node, "Attr_Prt_PrtEmit", 1.);
        set_prop(&mut node, "Attr_Prt_Force_x", 0.1);
        let mut runtime = ParticleRuntime::new(ParticleDefinition::from_node(&node).unwrap(), 1);
        let identity = Mat44::new_identity();
        runtime.show();
        runtime.update(0., &identity);
        runtime.particles[0].vel.y = 0.1;
        let dt = f32::from_bits(1.0_f32.to_bits() - 1);
        runtime.update(dt, &identity);
        assert_eq!(runtime.particles()[0].vel.y.to_bits(), 0x3200_0000);
    }

    #[test]
    fn unbiased_particles_expire_at_authored_lifetimes_below_the_old_minimum() {
        let mut node = fixture();
        let life = 1.0 / 65536.0;
        set_prop(&mut node, "Attr_Prt_PrtLife", life);
        set_prop(&mut node, "Attr_Prt_PrtEmit", 1.);
        let mut runtime = ParticleRuntime::new(ParticleDefinition::from_node(&node).unwrap(), 1);
        let identity = Mat44::new_identity();
        runtime.show();
        runtime.update(0., &identity);
        assert_eq!(runtime.particles()[0].life, life);
        runtime.update(life * 0.5, &identity);
        assert_eq!(runtime.particles().len(), 1);
        runtime.update(life * 0.5, &identity);
        assert!(runtime.particles().is_empty());
    }

    #[test]
    fn particles_age_on_birth_and_full_emitters_do_not_refill_until_a_later_tick() {
        let mut node = fixture();
        set_prop(&mut node, "Attr_Prt_MaxPrt", 1.);
        set_prop(&mut node, "Attr_Prt_PrtEmit", 1.);
        set_prop(&mut node, "Attr_Prt_EmitGap", 0.25);
        set_prop(&mut node, "Attr_Prt_PrtLife", 0.5);
        let mut runtime = ParticleRuntime::new(ParticleDefinition::from_node(&node).unwrap(), 1);
        let identity = Mat44::new_identity();
        runtime.show();
        runtime.update(0., &identity);
        assert_eq!(runtime.particles().len(), 1);
        runtime.update(0.5, &identity);
        assert!(runtime.particles().is_empty());
        runtime.update(0.25, &identity);
        assert_eq!(runtime.particles().len(), 1);
        assert_eq!(runtime.particles()[0].age, 0.25);
        runtime.reset();
        runtime.update(0.5, &identity);
        assert!(runtime.particles().is_empty());
    }

    #[test]
    fn particle_clocks_admit_rounded_equality() {
        let mut node = fixture();
        set_prop(&mut node, "Attr_Prt_MaxPrt", 1.);
        set_prop(&mut node, "Attr_Prt_PrtEmit", 1.);
        set_prop(&mut node, "Attr_Prt_EmitGap", 1.);
        set_prop(&mut node, "Attr_Prt_PrtLife", 1.);
        let mut runtime = ParticleRuntime::new(ParticleDefinition::from_node(&node).unwrap(), 1);
        let identity = Mat44::new_identity();
        let previous = f32::from_bits(1.0_f32.to_bits() - 1);
        let dt = f32::EPSILON / 4.;
        runtime.show();
        runtime.emit_accum = previous;
        runtime.update(dt / 2., &identity);
        assert!(runtime.particles().is_empty());
        assert_eq!(runtime.emit_accum, previous);
        runtime.update(dt, &identity);
        assert_eq!(runtime.particles().len(), 1);
        runtime.particles[0].age = previous;
        runtime.emission.apply_task(false, false, 0., 1);
        runtime.update(dt / 2., &identity);
        assert_eq!(runtime.particles().len(), 1);
        assert_eq!(runtime.particles()[0].age, previous);
        runtime.update(dt, &identity);
        assert!(runtime.particles().is_empty());
    }

    #[test]
    fn billboard_mesh_builds_camera_aligned_rotated_quads() {
        let mut node = fixture();
        set_prop(&mut node, "Attr_Prt_PrtEmit", 1.);
        set_prop(&mut node, "Attr_Prt_Size_x", 0.);
        set_prop(&mut node, "Attr_Prt_Size_y", 0.);
        set_prop(&mut node, "Attr_Prt_Size_z", 0.);
        set_prop(&mut node, "Attr_Prt_Start2DRotate", 0.);
        set_prop(&mut node, "Attr_Prt_End2DRotate", 0.);
        set_prop(&mut node, "Attr_Prt_StartSize_x", 4.);
        set_prop(&mut node, "Attr_Prt_StartSize_y", 6.);
        let mut rt = ParticleRuntime::new(ParticleDefinition::from_node(&node).unwrap(), 1);
        rt.show();
        rt.update(0., &Mat44::new_identity());
        let (vb, indices) = rt.build_billboard_mesh(Vec3::new(1., 0., 0.), Vec3::new(0., 1., 0.));
        assert_eq!(vb.count(), 4);
        assert_eq!(indices, vec![0, 1, 2, 1, 3, 2]);
        let p0 = vb.position(0).unwrap();
        let p3 = vb.position(3).unwrap();
        assert!((p0.x + 2.).abs() < 1e-5 && (p0.y - 3.).abs() < 1e-5);
        assert!((p3.x - 2.).abs() < 1e-5 && (p3.y + 3.).abs() < 1e-5);
    }

    #[test]
    fn bounded_particle_radial_motion_matches_native_repulsion() {
        let mut definition = ParticleDefinition::from_node(&fixture()).unwrap();
        definition.gravitate = -12.;
        definition.gravitate_pos = Vec3::new(3.126, 5.234, 8.678);
        let mut runtime = ParticleRuntime::new(definition, 42);
        let frame = Mat44::new_identity();
        runtime.show();
        runtime.update(0., &frame);
        runtime.stop_emitting();

        let particle = &mut runtime.particles[0];
        particle.pos = Vec3::new(2., -3., 5.);
        particle.vel = Vec3::new(0., 0., 0.);
        particle.life = 2.;
        runtime.update(0.25, &frame);

        let pos = runtime.particles()[0].pos;
        assert_eq!(
            [pos.x, pos.y, pos.z].map(f32::to_bits),
            [0x3fd06c51, 0xc0b6fa52, 0x40724bf5]
        );
    }

    #[test]
    fn particle_gravitate_rounds_direction_and_displacement() {
        let mut axis = Vec3::new(-1., 0., 0.);
        apply_particle_gravitate(&mut axis, Vec3::new_zeros(), 1.);
        assert_eq!([axis.x, axis.y, axis.z], [0.; 3]);

        let mut oblique = Vec3::new_zeros();
        let [x, y, z] = [0x400a_0cc1, 0x411f_2f99, 0xc0d0_a8e9].map(f32::from_bits);
        apply_particle_gravitate(&mut oblique, Vec3::new(x, y, z), 3.);
        assert_eq!(
            [oblique.x, oblique.y, oblique.z].map(f32::to_bits),
            [0x3f09_0358, 0x401d_fd8d, 0xbfcf_17c0]
        );
    }

    #[test]
    fn bounded_particle_color_size_and_angle_match_runtime_rounding() {
        let definition = ParticleDefinition::from_node(&fixture()).unwrap();
        let mut runtime = ParticleRuntime::new(definition, 42);
        let frame = Mat44::new_identity();
        runtime.show();
        runtime.update(0., &frame);
        runtime.stop_emitting();

        let epsilon = f32::EPSILON;
        let particle = &mut runtime.particles[0];
        particle.life = 2.;
        particle.start_color = [1.; 4];
        particle.color_rate = [-1. - epsilon; 4];
        particle.start_size = [1.; 2];
        particle.size_rate = [-1. - epsilon; 2];
        particle.rot2d = 1.;
        particle.rot2d_rate = -1. - epsilon;

        runtime.update(1. - epsilon, &frame);

        let particle = &runtime.particles()[0];
        assert_eq!(particle.color, [0.; 4]);
        assert_eq!(particle.size, [0.; 2]);
        assert_eq!(particle.rot2d, 0.);
    }

    #[test]
    fn cylinder_emitter_gravity_and_zero_emit_gap_match_native() {
        let mut node = fixture();
        if let P::String(p) = node
            .properties
            .iter_mut()
            .find(|p| *p.name() == "Attr_Prt_EmitterType")
            .unwrap()
        {
            // GBK for "圆柱体"
            p.value =
                fileformats::utils::SizedString::from_bytes(b"\xd4\xb2\xd6\xf9\xcc\xe5".to_vec());
        }
        set_prop(&mut node, "Attr_Prt_AlphaBlend_off", 0.);
        set_prop(&mut node, "Attr_Prt_EmitGap", 0.);
        set_prop(&mut node, "Attr_Prt_Force_x", -250.);
        set_prop(&mut node, "Attr_Prt_InitVel", 0.);
        set_prop(&mut node, "Attr_Prt_Size_x", 120.);
        set_prop(&mut node, "Attr_Prt_Size_y", 200.);
        set_prop(&mut node, "Attr_Prt_Size_z", 20.);
        set_prop(&mut node, "Attr_Prt_PrtEmit", 40.);
        set_prop(&mut node, "Attr_Prt_Start2DRotate", 0.);
        set_prop(&mut node, "Attr_Prt_End2DRotate", 0.);
        set_prop(&mut node, "Attr_Prt_StartSize_x", 10.);
        set_prop(&mut node, "Attr_Prt_StartSize_y", 20.);
        for (name, value) in [
            ("Attr_Prt_Strip", 0),
            ("Attr_Prt_Strip_Twice", 1),
            ("Attr_prt_Inherit_Frame", 0),
        ] {
            node.properties.push(P::Int(V {
                name: name.into(),
                value,
            }));
        }
        node.property_count = node.properties.len() as u32;

        let def = ParticleDefinition::from_node(&node).expect("cylinder H_187 particle");
        assert_eq!(def.emitter_shape, EmitterShape::Cylinder);
        assert!(def.additive);
        assert_eq!(def.gravity, -250.);

        let mut rt = ParticleRuntime::new(def, 42);
        rt.show();
        let identity = Mat44::new_identity();
        rt.update(0., &identity);
        assert_eq!(rt.particles().len(), 40);
        // Cylinder annular spawn: radius in [60, 100], y in [-10, 10].
        for p in rt.particles() {
            let r = (p.pos.x * p.pos.x + p.pos.z * p.pos.z).sqrt();
            assert!((59.9..=100.1).contains(&r), "r={r}");
            assert!(p.pos.y.abs() <= 10.0 + 1e-4, "y={}", p.pos.y);
        }
        // Negative Force_x accelerates vel.y upward (vel.y -= force_x * dt) and
        // emit_gap=0 emits again on the next frame.
        let initial_y = rt.particles()[0].pos.y;
        rt.update(0.1, &identity);
        assert_eq!(rt.particles().len(), 80);
        assert_eq!(rt.particles()[0].pos.y, initial_y);
        assert!((rt.particles()[0].vel.y - 25.0).abs() < 1e-4);

        // Nonzero Attr_Prt_Strip fails closed.
        set_prop(&mut node, "Attr_Prt_Strip", 1.);
        assert!(ParticleDefinition::from_node(&node).is_none());
        rt.hide();
        let (hidden_vb, hidden_idx) =
            rt.build_billboard_mesh(Vec3::new(1., 0., 0.), Vec3::new(0., 1., 0.));
        assert_eq!(hidden_vb.count(), 0);
        assert!(hidden_idx.is_empty());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_h077_particles_parse_decode_texture_and_drive_dust_tasks() {
        use super::super::effect_cylinder::CylinderDefinition;
        use super::super::effect_dust_tasks::{DustTaskObjects, DustTaskPlan, DustTaskRuntime};
        use common::store_ext::StoreExt2;
        use image::GenericImageView;

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let path: PathBuf = [
            std::path::MAIN_SEPARATOR_STR,
            "gamedata",
            "effect",
            "script",
            "H_077.eft",
        ]
        .into_iter()
        .collect();
        let file = fileformats::pal4::eft::EftFile::read(&vfs.read_to_end(&path).unwrap()).unwrap();
        let plan = DustTaskPlan::from_root(&file.root).unwrap();
        let oxn = &super::super::effect_tasks::child(&file.root, "OxnList")
            .unwrap()
            .children;
        let p01 = ParticleDefinition::from_node(&oxn[plan.objects[0].definition_index]).unwrap();
        let lz = ParticleDefinition::from_node(&oxn[plan.objects[1].definition_index]).unwrap();
        assert_eq!(p01.label, "P_01");
        assert_eq!(lz.label, "lz");
        assert_eq!(p01.texture_path, lz.texture_path);
        assert_eq!(p01.rotate_deg, [-70., 0., 0.]);
        assert_eq!(lz.box_size, [30., 30., 12.]);
        assert_eq!(lz.gravitate, -5.);

        let image = image::load_from_memory(&vfs.read_to_end(&p01.texture_path).unwrap()).unwrap();
        assert!(image.width() > 0 && image.height() > 0);
        eprintln!(
            "H_077 particles: P_01 + lz texture {}x{}",
            image.width(),
            image.height()
        );

        let cyl_node = &oxn[plan.objects[2].definition_index];
        let cylinder = CylinderDefinition::from_node(cyl_node, [128, 256]).unwrap();

        struct Objects {
            p01: ParticleRuntime,
            lz: ParticleRuntime,
            cylinder: CylinderDefinition,
        }
        impl DustTaskObjects for Objects {
            fn show(&mut self, object: usize) {
                match object {
                    0 => self.p01.show(),
                    1 => self.lz.show(),
                    _ => {}
                }
            }
            fn hide(&mut self, object: usize) {
                match object {
                    0 => self.p01.hide(),
                    1 => self.lz.hide(),
                    _ => {}
                }
            }
            fn decrease(&mut self, object: usize, time: f32) {
                match object {
                    0 => self.p01.decrease(time),
                    1 => self.lz.decrease(time),
                    _ => {}
                }
            }
            fn scale(&self, _: usize) -> [f32; 3] {
                self.cylinder.scale
            }
            fn set_scale(&mut self, _: usize, scale: [f32; 3]) {
                self.cylinder.scale = scale;
            }
            fn color(&self, _: usize) -> [u8; 4] {
                self.cylinder.color()
            }
            fn set_color(&mut self, _: usize, color: [u8; 4]) {
                self.cylinder.set_color(color);
            }
        }

        let mut objects = Objects {
            p01: ParticleRuntime::new(p01, 42),
            lz: ParticleRuntime::new(lz, 99),
            cylinder,
        };
        let mut tasks = DustTaskRuntime::new(plan);
        let identity = Mat44::new_identity();
        let mut saw_p01 = false;
        let mut saw_lz = false;
        for _ in 0..400 {
            assert!(tasks.advance(0.05, &mut objects));
            objects.p01.update(0.05, &identity);
            objects.lz.update(0.05, &identity);
            saw_p01 |= !objects.p01.particles().is_empty();
            saw_lz |= !objects.lz.particles().is_empty();
            if tasks.finished() {
                break;
            }
        }
        assert!(tasks.finished());
        assert!(saw_p01 && saw_lz);
        assert!(!objects.p01.is_visible() && !objects.lz.is_visible());
    }
}
