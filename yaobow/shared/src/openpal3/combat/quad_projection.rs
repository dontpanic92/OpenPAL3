use radiance::{math::Mat44, scene::Camera};

use super::{
    effect_playback::PlaybackError,
    quad_draw::{IDENTITY, multiply_matrices},
};

/// Native world-to-eye rows, without projection or D3D's fixed view reflection.
/// This is for world-space effects, not actor-local coordinates or billboards
/// whose centers have already been transformed to eye space.
pub fn native_camera_view(camera: &Camera) -> Result<[[f32; 4]; 4], PlaybackError> {
    let world = camera.transform().matrix();
    if world
        .floats()
        .iter()
        .flatten()
        .any(|value| !value.is_finite())
        || world[3] != [0., 0., 0., 1.]
    {
        return Err(PlaybackError::InvalidParameters);
    }
    // Mat44::inversed is a rigid inverse, not a general matrix inverse.
    for a in 0..3 {
        for b in a..3 {
            let dot: f64 = (0..3)
                .map(|r| f64::from(world[r][a]) * f64::from(world[r][b]))
                .sum();
            if (dot - f64::from(u8::from(a == b))).abs() > 0.0001 {
                return Err(PlaybackError::InvalidParameters);
            }
        }
    }
    let determinant = f64::from(world[0][0])
        * (f64::from(world[1][1]) * f64::from(world[2][2])
            - f64::from(world[1][2]) * f64::from(world[2][1]))
        - f64::from(world[0][1])
            * (f64::from(world[1][0]) * f64::from(world[2][2])
                - f64::from(world[1][2]) * f64::from(world[2][0]))
        + f64::from(world[0][2])
            * (f64::from(world[1][0]) * f64::from(world[2][1])
                - f64::from(world[1][1]) * f64::from(world[2][0]));
    if determinant <= 0. {
        return Err(PlaybackError::InvalidParameters);
    }
    let view = Mat44::inversed(world);
    // C_radiance = S * C_native, S = diag(-1,1,-1,1).
    // Native row view = transpose(V_radiance * S) = S * transpose(V_radiance).
    let native: [[f32; 4]; 4] = std::array::from_fn(|r| {
        std::array::from_fn(|c| {
            if r == 0 || r == 2 {
                -view[c][r]
            } else {
                view[c][r]
            }
        })
    });
    if native.iter().flatten().any(|value| !value.is_finite()) {
        return Err(PlaybackError::InvalidParameters);
    }
    Ok(native)
}

/// Original D3D projection after upload-time depth offset. This is not the
/// Radiance/OpenGL projection and does not contain the native fixed view.
pub struct QuadProjection {
    uploaded: [[f32; 4]; 4],
}

impl QuadProjection {
    #[cfg(not(vita))]
    pub(crate) fn for_scene(camera: &Camera) -> Self {
        let gl = camera.projection_matrix();
        // Transpose for D3D row vectors, flip the forward axis, and map depth to [0, 1].
        Self {
            uploaded: std::array::from_fn(|r| {
                let z_sign = if r == 2 { -1. } else { 1. };
                [gl[0][r], gl[1][r], (gl[2][r] + gl[3][r]) * 0.5, gl[3][r]]
                    .map(|value| value * z_sign)
            }),
        }
    }

    pub fn perspective(
        horizontal_fov_degrees: f32,
        width: u32,
        height: u32,
        near: f32,
        far: f32,
        depth_offset: i32,
    ) -> Result<Self, PlaybackError> {
        if !horizontal_fov_degrees.is_finite()
            || horizontal_fov_degrees <= 0.
            || horizontal_fov_degrees >= 180.
        {
            return Err(PlaybackError::InvalidParameters);
        }
        let angle = f64::from(horizontal_fov_degrees) * f64::from(f32::from_bits(0x3c0efa35));
        let half_width = (angle.sin() * f64::from(near) / angle.cos()) as f32;
        Self::build(half_width, width, height, near, far, depth_offset, true)
    }

    pub fn orthographic(
        half_width: f32,
        width: u32,
        height: u32,
        near: f32,
        far: f32,
        depth_offset: i32,
    ) -> Result<Self, PlaybackError> {
        Self::build(half_width, width, height, near, far, depth_offset, false)
    }

    fn build(
        half_width: f32,
        width: u32,
        height: u32,
        near: f32,
        far: f32,
        depth_offset: i32,
        perspective: bool,
    ) -> Result<Self, PlaybackError> {
        if !half_width.is_finite()
            || half_width <= 0.
            || width == 0
            || width > i32::MAX as u32
            || height == 0
            || height > i32::MAX as u32
            || !near.is_finite()
            || near <= 0.
            || !far.is_finite()
            || far <= near
        {
            return Err(PlaybackError::InvalidParameters);
        }
        let half_height = (f64::from(height) * f64::from(half_width) / f64::from(width)) as f32;
        let range = f64::from(far) - f64::from(near);
        let mut uploaded = [[0f32; 4]; 4];
        if perspective {
            uploaded[0][0] = (f64::from(near) / f64::from(half_width)) as f32;
            uploaded[1][1] = (f64::from(near) / f64::from(half_height)) as f32;
            uploaded[2][2] = (f64::from(far) / range) as f32;
            uploaded[2][3] = 1.;
            uploaded[3][2] = (-f64::from(uploaded[2][2]) * f64::from(near)) as f32;
        } else {
            uploaded[0][0] = (1. / f64::from(half_width)) as f32;
            uploaded[1][1] = (1. / f64::from(half_height)) as f32;
            uploaded[2][2] = (1. / range) as f32;
            uploaded[3][2] = (-f64::from(near) / range) as f32;
            uploaded[3][3] = 1.;
        }
        // Original10019500 adjusts m22, not the translation/depth lane.
        if depth_offset != 0 {
            uploaded[2][2] = (f64::from(uploaded[2][2])
                - f64::from(depth_offset) * f64::from(f32::from_bits(0x37000040)))
                as f32;
        }
        if uploaded.iter().flatten().any(|value| !value.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(Self { uploaded })
    }

    /// Native model-view is already applied to camera-space billboard vertices.
    /// D3D still supplies its fixed view diag(1,1,-1,1), then projection.
    pub fn clip_transform(
        &self,
        model_view: [[f32; 4]; 4],
    ) -> Result<[[f32; 4]; 4], PlaybackError> {
        if model_view.iter().flatten().any(|value| !value.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let mut fixed_view = IDENTITY;
        fixed_view[2][2] = -1.;
        let result = multiply_matrices(multiply_matrices(model_view, fixed_view), self.uploaded);
        if result.iter().flatten().any(|value| !value.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::combat::camera::CameraPose;
    use serde_json::Value;

    #[cfg(not(vita))]
    #[test]
    fn combat_effect_projection_matches_the_arena_after_each_resize() {
        let mut camera = Camera::new_with_params(0.5, 4. / 3., 50., 6000.);
        super::super::camera::configure_projection(&mut camera, 4. / 3.).unwrap();
        for aspect in [4. / 3., 16. / 9., 2560. / 1080., 4. / 3.] {
            camera.set_aspect(aspect);
            let projection = QuadProjection::for_scene(&camera);
            let scene = camera.projection_matrix();
            assert_eq!(projection.uploaded[0][0], scene[0][0]);
            assert_eq!(projection.uploaded[1][1], scene[1][1]);
            let depth = |z| (z * projection.uploaded[2][2] + projection.uploaded[3][2]) / z;
            assert!(depth(50_f32).abs() < 1e-6);
            assert!((depth(6000.) - 1.).abs() < 1e-6);
        }
    }

    #[cfg(not(vita))]
    #[test]
    fn scene_effect_projection_preserves_the_scene_frustum_and_remaps_depth() {
        let mut camera = Camera::new_with_params(0.7, 1.8, 10., 100.);
        for orthographic in [false, true] {
            if orthographic {
                camera.set_orthographic(120.);
            }
            let projection = QuadProjection::for_scene(&camera)
                .clip_transform(IDENTITY)
                .unwrap();
            for z in [-10., -37., -100.] {
                let point = [5., 7., z, 1.];
                let clip = |matrix: &[[f32; 4]; 4]| {
                    std::array::from_fn::<_, 4, _>(|r| {
                        (0..4).map(|c| matrix[r][c] * point[c]).sum::<f32>()
                    })
                };
                let gl = clip(camera.projection_matrix().floats());
                let d3d = clip(&std::array::from_fn(|r| {
                    std::array::from_fn(|c| projection[c][r])
                }));
                for axis in [0, 1, 3] {
                    assert!((d3d[axis] - gl[axis]).abs() < 1e-5);
                }
                assert!((d3d[2] - (gl[2] + gl[3]) * 0.5).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn reflected_camera_converts_native_world_points_and_rejects_nonrigid_transforms() {
        let mut camera = Camera::new();
        let mut reflected = IDENTITY;
        reflected[0][0] = -1.;
        reflected[2][2] = -1.;
        assert_eq!(native_camera_view(&camera).unwrap(), reflected);
        CameraPose {
            values: [10., 20., 30., 0., 0., 0.],
        }
        .apply(&mut camera)
        .unwrap();
        let mut expected = IDENTITY;
        expected[3][..3].copy_from_slice(&[-10., -20., -30.]);
        assert_eq!(native_camera_view(&camera).unwrap(), expected);
        for (r, c, value) in [
            (0, 0, 0.),
            (0, 0, 2.),
            (0, 1, 0.25),
            (0, 0, -1.),
            (0, 3, f32::NAN),
            (0, 3, f32::INFINITY),
            (3, 0, 0.01),
            (3, 3, 0.),
        ] {
            let mut invalid = Mat44::new_identity();
            invalid[r][c] = value;
            camera.transform_mut().set_matrix(invalid);
            assert_eq!(
                native_camera_view(&camera),
                Err(PlaybackError::InvalidParameters),
                "matrix [{r}][{c}]={value}"
            );
        }
        CameraPose {
            values: [0., 0., 0., 0., 0., std::f32::consts::FRAC_PI_4],
        }
        .apply(&mut camera)
        .unwrap();
        let mut overflow = *camera.transform().matrix();
        for r in 0..3 {
            overflow[r][3] = f32::MAX;
        }
        camera.transform_mut().set_matrix(overflow);
        assert_eq!(
            native_camera_view(&camera),
            Err(PlaybackError::InvalidParameters)
        );
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_CAMERA_ORACLE"]
    fn radiance_camera_boundary_matches_original_battle_camera_world_to_eye_samples() {
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_CAMERA_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let float = |value: &Value| f32::from_bits(value.as_u64().unwrap() as u32);
        let mut samples = 0;
        for (index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let pose = CameraPose {
                values: std::array::from_fn(|i| float(&case["pose"][i])),
            };
            let mut camera = Camera::new();
            pose.apply(&mut camera).unwrap();
            let view = native_camera_view(&camera).unwrap();
            let clip = QuadProjection::perspective(50., 800, 600, 50., 6000., 0)
                .unwrap()
                .clip_transform(view)
                .unwrap();
            let eye_scale = pose.values[..3]
                .iter()
                .fold(1f32, |scale, value| scale.max(value.abs()));
            for r in 0..4 {
                for c in 0..4 {
                    let expected = float(&case["view"][r * 4 + c]);
                    let tolerance = if r == 3 {
                        0.0001 + eye_scale * 0.000002
                    } else {
                        0.000002
                    };
                    assert!(
                        (view[r][c] - expected).abs() <= tolerance,
                        "pose {index}, view [{r}][{c}]: {} != {expected}",
                        view[r][c]
                    );
                }
            }
            for sample in case["samples"].as_array().unwrap() {
                let world: [f32; 3] = std::array::from_fn(|i| float(&sample["world"][i]));
                let scale = world
                    .iter()
                    .fold(eye_scale, |scale, value| scale.max(value.abs()));
                for c in 0..3 {
                    let actual = ((0..3)
                        .map(|r| f64::from(world[r]) * f64::from(view[r][c]))
                        .sum::<f64>()
                        + f64::from(view[3][c])) as f32;
                    let expected = float(&sample["eye"][c]);
                    assert!(
                        (actual - expected).abs() <= 0.0001 + scale * 0.000002,
                        "pose {index}, sample {samples}, component {c}: {actual} != {expected}"
                    );
                }
                let projected: [f64; 4] = std::array::from_fn(|c| {
                    (0..3)
                        .map(|r| f64::from(world[r]) * f64::from(clip[r][c]))
                        .sum::<f64>()
                        + f64::from(clip[3][c])
                });
                let native_w = -float(&sample["eye"][2]);
                assert_eq!(projected[3].is_sign_positive(), native_w.is_sign_positive());
                for c in 0..3 {
                    let actual = (projected[c] / projected[3]) as f32;
                    let expected = float(&sample["projected"][c]);
                    let tolerance = 0.00001 + scale * 0.000004 / native_w.abs();
                    assert!(
                        (actual - expected).abs() <= tolerance,
                        "pose {index}, projected sample {samples}, component {c}: {actual} != {expected}"
                    );
                }
                samples += 1;
            }
        }
        assert!(samples > 0);
    }

    #[test]
    fn camera_space_quads_keep_native_handedness_depth_range_and_reject_invalid_inputs() {
        let projection = QuadProjection::perspective(90., 4, 4, 1., 2., 0).unwrap();
        let clip = projection.clip_transform(IDENTITY).unwrap();
        for (z, expected) in [(-1., 0.), (-1.25, 0.4), (-2., 1.)] {
            let projected_z = z * clip[2][2] + clip[3][2];
            let w = z * clip[2][3] + clip[3][3];
            assert!((projected_z / w - expected).abs() < 0.000001);
            assert!(w > 0.);
        }
        for fov in [0., -1., 180., f32::NAN] {
            assert!(QuadProjection::perspective(fov, 800, 600, 50., 6000., 0).is_err());
        }
        for (width, height, near, far) in [
            (0, 600, 50., 6000.),
            (800, 0, 50., 6000.),
            (u32::MAX, 600, 50., 6000.),
            (800, 600, 0., 6000.),
            (800, 600, 50., 50.),
            (800, 600, 50., f32::INFINITY),
        ] {
            assert!(QuadProjection::orthographic(5., width, height, near, far, 0).is_err());
        }
        let mut invalid = IDENTITY;
        invalid[0][0] = f32::NAN;
        assert!(projection.clip_transform(invalid).is_err());
        let mut huge = IDENTITY;
        huge[2][2] = f32::MAX;
        assert!(projection.clip_transform(huge).is_err());
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_PROJECTION_ORACLE"]
    fn original_projection_uploads_and_all_native_clip_products_match() {
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_PROJECTION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        fn matrix(value: &Value) -> [[f32; 4]; 4] {
            std::array::from_fn(|r| {
                std::array::from_fn(|c| f32::from_bits(value[r * 4 + c].as_u64().unwrap() as u32))
            })
        }
        let mut products = 0;
        for (index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let width = case["width"].as_u64().unwrap() as u32;
            let height = case["height"].as_u64().unwrap() as u32;
            let near = case["near"].as_f64().unwrap() as f32;
            let far = case["far"].as_f64().unwrap() as f32;
            let offset = case["offset"].as_i64().unwrap() as i32;
            let fov = case["fov"].as_f64().unwrap() as f32;
            let projection = if fov != 0. {
                QuadProjection::perspective(fov, width, height, near, far, offset)
            } else {
                QuadProjection::orthographic(
                    case["half_width"].as_f64().unwrap() as f32,
                    width,
                    height,
                    near,
                    far,
                    offset,
                )
            }
            .unwrap();
            assert_eq!(
                projection.uploaded.map(|r| r.map(f32::to_bits)),
                matrix(&case["projection"]).map(|r| r.map(f32::to_bits)),
                "projection {index}"
            );
            for composed in case["composed"].as_array().unwrap() {
                let clip = projection
                    .clip_transform(matrix(&composed["model_view"]))
                    .unwrap();
                assert_eq!(
                    clip.map(|r| r.map(f32::to_bits)),
                    matrix(&composed["clip"]).map(|r| r.map(f32::to_bits)),
                    "clip {index}"
                );
                products += 1;
            }
        }
        assert!(products > 0);
    }
}
