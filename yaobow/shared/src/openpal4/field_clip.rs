use radiance::{
    math::{Mat44, Vec3},
    rendering::{
        BlendMode, CameraClipSample, SharedColorClipDecision, SharedColorClipDepth,
        SharedColorClipPolicy,
    },
};

pub const FIELD_CLIP_POLICY: SharedColorClipPolicy = SharedColorClipPolicy {
    initial_latch: true,
    reset_color: [255; 4],
    evaluate: evaluate,
    depth: depth,
};

fn evaluate(
    world: &Mat44,
    eye: &Vec3,
    center: [f32; 3],
    cutoff: f32,
    near: bool,
) -> SharedColorClipDecision {
    let sample = super::native_math::sample_field_camera_clip(world, eye, center, cutoff);
    let color = match sample {
        CameraClipSample::Near => (!near).then_some([255; 4]),
        CameraClipSample::Fade(byte) => Some([byte; 4]),
        CameraClipSample::Culled => None,
    };
    SharedColorClipDecision {
        latch: sample == CameraClipSample::Near,
        color,
        culled: sample == CameraClipSample::Culled,
    }
}

fn depth(blend: BlendMode, color: [u8; 4]) -> Option<SharedColorClipDepth> {
    match (blend, color[3]) {
        (BlendMode::Additive, _) => None,
        (BlendMode::Opaque, 255) => Some(SharedColorClipDepth::Opaque),
        (_, alpha) => Some(SharedColorClipDepth::Blended {
            // Startup GREATER/0 rejects a zero-alpha base without skipping its follow-up.
            alpha_ref: if alpha == 0 { 2. } else { f32::MIN_POSITIVE },
        }),
    }
}
