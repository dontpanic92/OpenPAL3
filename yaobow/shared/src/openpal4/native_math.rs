use radiance::math::Vec3;

pub(super) fn vector_length(vector: Vec3) -> f32 {
    let (x, y, z) = (
        f64::from(vector.x),
        f64::from(vector.y),
        f64::from(vector.z),
    );
    sqrt_lookup((x * x + y * y + z * z) as f32)
}

pub(super) fn sqrt_lookup(squared: f32) -> f32 {
    if squared == 0. || !squared.is_finite() {
        return squared;
    }

    // Retail indexes its sqrt table by exponent parity and the top 13
    // mantissa bits of the promoted squared length. It keeps the low word.
    let bits = f64::from(squared).to_bits();
    let exponent = (bits >> 52) as i32 - 1023;
    let sample = (((1023 + (exponent & 1)) as u64) << 52) | (bits & 0x000f_ff80_0000_0000);
    let mantissa = f64::from_bits(sample).sqrt().to_bits() & 0x000f_ffff_0000_0000;
    let exponent = ((1023 + (exponent >> 1)) as u64) << 52;
    f64::from_bits(exponent | mantissa | (bits & u64::from(u32::MAX))) as f32
}

pub(super) fn renderware_table_sqrt(squared: f32, inverse: bool) -> f32 {
    if squared == 0.0 {
        return 0.0;
    }

    // RenderWare's two tables use the same rounded index and opposite exponent adjustments.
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
