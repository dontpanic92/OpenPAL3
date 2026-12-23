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
