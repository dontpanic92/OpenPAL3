use radiance::{
    math::{Mat44, Vec3},
    rendering::CameraClipSample,
};

pub(super) fn advance_linear_clock(elapsed: &mut f32, duration: f32, delta: f32) -> bool {
    let updated = f64::from(*elapsed) + f64::from(delta);
    *elapsed = (updated as f32).min(duration);
    updated >= f64::from(duration)
}

pub(super) fn linear_interpolate(start: Vec3, target: Vec3, fraction: f32) -> Vec3 {
    // Mode 0 of 0x00661bf0 rounds the fraction and the output, not each product.
    let t = f64::from(fraction);
    let blend = |a, b| (f64::from(a) * (1. - t) + f64::from(b) * t) as f32;
    Vec3::new(
        blend(start.x, target.x),
        blend(start.y, target.y),
        blend(start.z, target.z),
    )
}

pub(super) fn acos_approx(dot: f32) -> f64 {
    if !(-1. ..=1.).contains(&dot) {
        return 0.;
    }
    let x = f64::from(dot.abs());
    let angle = (((f64::from(-0.018_729_3_f32) * x + f64::from(0.074_261_f32)) * x
        - f64::from(0.212_114_4_f32))
        * x
        + f64::from(1.570_728_8_f32))
        * (1. - x).sqrt();
    if dot < 0. {
        f64::from(std::f32::consts::PI) - angle
    } else {
        angle
    }
}

pub(super) fn vector_length(vector: Vec3) -> f32 {
    let x = f64::from(vector.x);
    let y = f64::from(vector.y);
    let z = f64::from(vector.z);
    sqrt_lookup((x * x + y * y + z * z) as f32)
}

pub(super) fn sqrt_lookup(squared: f32) -> f32 {
    lookup_root(squared, f64::sqrt) as f32
}

fn field_vector_length(Vec3 { x, y, z }: Vec3) -> f64 {
    // Both the field sum of squares and the lookup table use 24-bit precision.
    lookup_root(x * x + y * y + z * z, |sample| {
        f64::from(sample.sqrt() as f32)
    })
}

fn lookup_root(squared: f32, table_root: impl FnOnce(f64) -> f64) -> f64 {
    if squared == 0. || !squared.is_finite() {
        return f64::from(squared);
    }

    // The address uses exponent parity and the top 13 promoted mantissa bits.
    // The result retains the input's low word.
    let bits = f64::from(squared).to_bits();
    let exponent = (bits >> 52) as i32 - 1023;
    let sample = (((1023 + (exponent & 1)) as u64) << 52) | (bits & 0x000f_ff80_0000_0000);
    let mantissa = table_root(f64::from_bits(sample)).to_bits() & 0x000f_ffff_0000_0000;
    let exponent = ((1023 + (exponent >> 1)) as u64) << 52;
    f64::from_bits(exponent | mantissa | (bits & u64::from(u32::MAX)))
}

pub(super) fn sample_field_camera_clip(
    world: &Mat44,
    eye: &Vec3,
    [x, y, z]: [f32; 3],
    cutoff: f32,
) -> CameraClipSample {
    // RenderWare SSE adds translation to the X term first.
    let row =
        |[right, up, at, translation]: [f32; 4]| (x * right + translation) + (z * at + y * up);
    let center = Vec3::new(row(world[0]), row(world[1]), row(world[2]));
    let distance = field_vector_length(Vec3::sub(&center, eye));
    // Compare the full lookup result before rounding the ramp subtraction.
    if distance > f64::from(cutoff) {
        return CameraClipSample::Culled;
    }
    let remaining = (f64::from(cutoff) - distance) as f32;
    if remaining > 50. {
        return CameraClipSample::Near;
    }
    CameraClipSample::Fade((remaining * 0.02 * 255. + 0.5) as u8)
}

#[cfg(test)]
#[test]
fn field_camera_clip_matches_retail_precision_and_ramp() {
    use CameraClipSample::{Culled, Fade, Near};

    let identity = Mat44::new_identity();
    let center = [10., 20., 30.];
    let sample = |x: f32, y: f32, z: f32| {
        sample_field_camera_clip(
            &identity,
            &Vec3::new(10. - x, 20. - y, 30. - z),
            center,
            1200.,
        )
    };
    assert_eq!(
        field_vector_length(Vec3::new(1., 1. / 128., 1. / 128.)).to_bits(),
        0x3ff0_0040_0000_0000
    );
    assert_eq!(sample(20.070_267, 1149.824_8, 0.), Near);
    assert_eq!(sample(20.506_578, 1174.821, 0.), Fade(128));
    assert_eq!(sample(1200., 0., 0.), Fade(0));
    assert_eq!(sample(20.942_888, 1199.817_3, 0.), Culled);
    assert_eq!(sample(-206.085_45, 1101.560_9, -429.059_9), Culled);

    for (rows, eye, expected) in [
        (
            [
                [0.328_561_66, 0.686_482_25, -0.328_469_96, 862.049_44],
                [-1.239_198, 0.182_014_3, -0.087_090_716, 681.393_07],
                [0., 0.242_480_67, 0.995_298_15, 148.591_66],
            ],
            Vec3::new(856.102_84, -528.861_6, 133.395_32),
            Culled,
        ),
        (
            [
                [0.243_135_63, -0.628_749_1, 0.740_510_7, 140.014_04],
                [1.655_531_2, 0.092_339_73, -0.108_753_34, 880.579_6],
                [0., 0.689_107, 0.690_223_3, 58.678_398],
            ],
            Vec3::new(90.692_09, -302.630_58, 79.418_945),
            Fade(0),
        ),
    ] {
        let mut world = identity;
        for (i, row) in rows.into_iter().enumerate() {
            world[i] = row;
        }
        assert_eq!(
            sample_field_camera_clip(&world, &eye, center, 1200.),
            expected
        );
    }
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
