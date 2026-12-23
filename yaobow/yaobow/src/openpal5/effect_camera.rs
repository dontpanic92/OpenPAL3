use anyhow::Context;
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal5::special_effect::TitleLensCue;
use fileformats::rwbs::{clump::Clump, read_anm, read_dff};
use radiance::comdef::{IScene, ISceneExt};
use radiance::components::mesh::skinned_mesh::AnimKeyFrame;
use radiance::math::{Mat44, Quaternion, Vec3};
use shared::loaders::{anm::load_anm_action, dff::frame_transform};
use shared::openpal5::asset_loader::AssetLoader;

pub(crate) struct EffectCamera {
    origin: [f32; 3],
    duration: f32,
    frames: Vec<CameraFrame>,
}

enum CameraFrame {
    Static(Mat44),
    Animated(Vec<AnimKeyFrame>),
}

impl EffectCamera {
    pub(crate) fn load(
        loader: &AssetLoader,
        role: u32,
        clip: i32,
        origin: [f32; 3],
        fallback_to_rest: bool,
    ) -> anyhow::Result<Self> {
        let (_, path) = loader.role_model_asset(role)?;
        let raw = loader
            .vfs()
            .read_to_end(format!("/Model/{}", path.replace('\\', "/")))?;
        let clumps = read_dff(&raw)?;
        let (clump, frame) = Self::find_atomic_frame(&clumps)?;
        let rig = (|| {
            let path = loader
                .animation_path(role as i32, clip)
                .with_context(|| format!("camera role {role} has no clip {clip}"))?;
            let raw_animation = loader.vfs().read_to_end(format!("/Model/{path}"))?;
            let actions = read_anm(&raw_animation)?;
            let action = actions.first().context("camera ANM has no action")?;
            anyhow::ensure!(
                action
                    .keyframes
                    .first()
                    .is_some_and(|frame| frame.ts == 0.0),
                "camera action has no initial keyframe"
            );
            Self::bind(
                clump,
                frame,
                origin,
                action.duration,
                load_anm_action(action),
            )
        })();
        match rig {
            Err(error) if fallback_to_rest => {
                log::warn!("PAL5 camera role {role} clip {clip}: {error:#}; using rest pose");
                let root = clump
                    .frames
                    .first()
                    .context("camera DFF has no clump root")?;
                Ok(Self {
                    origin,
                    duration: 1.0,
                    frames: vec![CameraFrame::Static(frame_transform(root))],
                })
            }
            other => other,
        }
    }

    fn find_atomic_frame(clumps: &[Clump]) -> anyhow::Result<(&Clump, usize)> {
        // Streaming and role cloning both prepend atomics, restoring file order.
        clumps
            .iter()
            .find_map(|clump| Some((clump, clump.atomics.first()?.frame as usize)))
            .context("camera DFF has no atomic")
    }

    fn bind(
        clump: &Clump,
        camera_frame: usize,
        origin: [f32; 3],
        duration: f32,
        mut tracks: Vec<Vec<AnimKeyFrame>>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            duration.is_finite() && duration > 0.0,
            "invalid camera duration {duration}"
        );
        let mut path = Vec::new();
        let mut index = camera_frame;
        loop {
            anyhow::ensure!(path.len() < clump.frames.len(), "cyclic camera rig");
            let frame = clump.frames.get(index).context("invalid camera frame")?;
            path.push(frame);
            if frame.parent < 0 {
                break;
            }
            index = frame.parent as usize;
        }
        path.reverse();
        let hierarchy = path
            .iter()
            .find_map(|frame| {
                let plugin = frame.hanim_plugin()?;
                (!plugin.bones.is_empty()).then_some(plugin)
            })
            .context("camera path has no HAnim hierarchy")?;
        anyhow::ensure!(
            tracks.len() == hierarchy.bones.len() && tracks.iter().all(|track| !track.is_empty()),
            "camera animation does not match its HAnim hierarchy"
        );
        let frames = path
            .into_iter()
            .map(|frame| {
                if let Some(slot) = frame.hanim_plugin().and_then(|node| {
                    hierarchy
                        .bones
                        .iter()
                        .position(|bone| bone.id == node.header.id)
                }) {
                    let track = std::mem::take(&mut tracks[slot]);
                    anyhow::ensure!(!track.is_empty(), "duplicate HAnim ID in camera path");
                    Ok(CameraFrame::Animated(track))
                } else {
                    Ok(CameraFrame::Static(frame_transform(frame)))
                }
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(Self {
            origin,
            duration,
            frames,
        })
    }

    pub(crate) fn matrix(&self, elapsed: f32) -> Mat44 {
        let time = elapsed % self.duration;
        let mut world = self
            .frames
            .iter()
            .fold(Mat44::new_identity(), |parent, frame| {
                let local = match frame {
                    CameraFrame::Static(local) => local.clone(),
                    CameraFrame::Animated(track) => {
                        let (position, rotation) = sample_camera(track, time);
                        let mut local = rotation.to_rotate_matrix();
                        local[0][3] = position.x;
                        local[1][3] = position.y;
                        local[2][3] = position.z;
                        local
                    }
                };
                Mat44::multiplied(&parent, &local)
            });
        for (row, value) in self.origin.into_iter().enumerate() {
            world[row][3] += value;
        }
        renderware_camera_basis(world)
    }

    pub(crate) fn apply_to_scene(&self, scene: &ComRc<IScene>, elapsed: f32) {
        scene
            .camera_mut()
            .transform_mut()
            .set_matrix(self.matrix(elapsed));
    }
}

pub(crate) fn lens_multiplier(cues: &[TitleLensCue], age: f32) -> f32 {
    cues.iter()
        .rfind(|cue| cue.time <= age)
        .map_or(1.0, |cue| cue.multiplier)
}

fn renderware_camera_basis(mut world: Mat44) -> Mat44 {
    // RenderWare projects along +at with screen-right = -right.
    for row in 0..3 {
        world[row][0] = -world[row][0];
        world[row][2] = -world[row][2];
    }
    world
}

fn sample_camera(track: &[AnimKeyFrame], timestamp: f32) -> (Vec3, Quaternion) {
    let (left, right, fraction) = sample_track(track, timestamp);
    (
        Vec3::new(
            left.position.x + (right.position.x - left.position.x) * fraction,
            left.position.y + (right.position.y - left.position.y) * fraction,
            left.position.z + (right.position.z - left.position.z) * fraction,
        ),
        Quaternion::slerp(&left.rotation, &right.rotation, fraction),
    )
}

fn sample_track(track: &[AnimKeyFrame], timestamp: f32) -> (&AnimKeyFrame, &AnimKeyFrame, f32) {
    if track.len() < 2 {
        let frame = &track[0];
        return (frame, frame, 0.0);
    }
    for pair in track.windows(2) {
        if timestamp <= pair[1].timestamp {
            let duration = (pair[1].timestamp - pair[0].timestamp).max(0.001);
            let fraction = ((timestamp - pair[0].timestamp) / duration).clamp(0.0, 1.0);
            return (&pair[0], &pair[1], fraction);
        }
    }
    let last = track.last().unwrap();
    (last, last, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::openpal5::scene::DEFAULT_VERTICAL_HALF_TAN;

    #[test]
    fn camera_matrix_converts_renderware_axes_without_moving_eye() {
        let camera = EffectCamera {
            origin: [0.0; 3],
            duration: 1.0,
            frames: vec![CameraFrame::Animated(camera_track(
                [1.0, 2.0, 3.0],
                2.0,
                1.0,
            ))],
        };
        let matrix = camera.matrix(0.0);
        assert_eq!(matrix[0][0], -1.0);
        assert_eq!(matrix[1][1], 1.0);
        assert_eq!(matrix[2][2], -1.0);
        assert_eq!([matrix[0][3], matrix[1][3], matrix[2][3]], [1.0, 2.0, 3.0]);
    }

    #[test]
    fn camera_keeps_native_view_window_on_resize() {
        let mut camera = radiance::scene::Camera::new();
        camera.set_perspective_vertical_half_tan(DEFAULT_VERTICAL_HALF_TAN);
        for aspect in [4.0 / 3.0, 16.0 / 10.0, 16.0 / 9.0] {
            camera.set_aspect(aspect);
            assert!((camera.projection_matrix()[0][0].recip() - 0.375 * aspect).abs() < 1e-5);
            assert!((camera.projection_matrix()[1][1].recip() - 0.375).abs() < 1e-5);
        }
    }

    #[test]
    fn lens_cues_apply_at_authored_times_and_can_restore_default() {
        let cues = [
            TitleLensCue {
                time: 0.5,
                multiplier: 1.25,
            },
            TitleLensCue {
                time: 2.0,
                multiplier: 1.0,
            },
        ];
        assert_eq!(lens_multiplier(&cues, 0.49), 1.0);
        assert_eq!(lens_multiplier(&cues, 0.5), 1.25);
        assert_eq!(lens_multiplier(&cues, 1.99), 1.25);
        assert_eq!(lens_multiplier(&cues, 2.0), 1.0);
    }

    fn camera_track(position: [f32; 3], end_y: f32, end: f32) -> Vec<AnimKeyFrame> {
        let [x, y, z] = position;
        [(0.0, y), (end, end_y)]
            .into_iter()
            .map(|(timestamp, y)| AnimKeyFrame {
                timestamp,
                position: Vec3::new(x, y, z),
                rotation: Quaternion::new(0.0, 0.0, 0.0, 1.0),
            })
            .collect()
    }

    fn camera_dff(atomic_parent: i32, atomic_frames: &[u32]) -> Vec<u8> {
        use fileformats::rwbs::ChunkType;

        fn chunk(ty: ChunkType, payload: &[u8]) -> Vec<u8> {
            let mut raw = ty.0.to_le_bytes().to_vec();
            raw.extend((payload.len() as u32).to_le_bytes());
            raw.extend(0x1c02002du32.to_le_bytes());
            raw.extend(payload);
            raw
        }

        let mut struct_payload = Vec::new();
        struct_payload.extend_from_slice(&6u32.to_le_bytes());
        for (parent, position) in [
            (-1i32, [10.0, 0.0, 0.0]),
            (atomic_parent, [0.0, 50.0, 0.0]),
            (1, [0.0, 0.0, 0.0]),
            (0, [100.0, 0.0, 0.0]),
            (3, [0.0, 0.0, 7.0]),
            (3, [0.0, 0.0, 0.0]),
        ] {
            for value in [
                1.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
                0.0,
                0.0,
                1.0,
                position[0],
                position[1],
                position[2],
            ] {
                struct_payload.extend_from_slice(&(value as f32).to_le_bytes());
            }
            struct_payload.extend_from_slice(&parent.to_le_bytes());
            struct_payload.extend_from_slice(&0u32.to_le_bytes());
        }

        let mut frames = chunk(ChunkType::STRUCT, &struct_payload);
        for words in [
            &[][..],
            &[256u32, 12, 0],
            &[256, 40, 0],
            &[256, 90, 4, 0, 36, 90, 0, 0, 40, 1, 3, 51, 2, 3, 12, 3, 1],
            &[],
            &[256, 51, 0],
        ] {
            let payload = if words.is_empty() {
                Vec::new()
            } else {
                let words: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
                chunk(ChunkType(0x11e), &words)
            };
            frames.extend(chunk(ChunkType::EXTENSION, &payload));
        }
        let counts: Vec<_> = [atomic_frames.len() as u32, 0, 1]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let mut clump = chunk(ChunkType::STRUCT, &counts);
        clump.extend(chunk(ChunkType::FRAME_LIST, &frames));
        clump.extend(chunk(
            ChunkType::GEOMETRY_LIST,
            &chunk(ChunkType::STRUCT, &0u32.to_le_bytes()),
        ));
        for &frame in atomic_frames {
            let mut fields = [0; 16];
            fields[..4].copy_from_slice(&frame.to_le_bytes());
            let mut atomic = chunk(ChunkType::STRUCT, &fields);
            atomic.extend(chunk(ChunkType::EXTENSION, &[]));
            clump.extend(chunk(ChunkType::ATOMIC, &atomic));
        }
        clump.extend(chunk(ChunkType::STRUCT, &2u32.to_le_bytes()));
        clump.extend(chunk(ChunkType::CAMERA, &[]));
        clump.extend(chunk(ChunkType::EXTENSION, &[]));
        chunk(ChunkType::CLUMP, &clump)
    }

    fn camera_tracks() -> Vec<Vec<AnimKeyFrame>> {
        vec![
            camera_track([2.0, 0.0, 0.0], 0.0, 2.0),
            camera_track([90.0, 0.0, 0.0], 0.0, 1.0),
            camera_track([50.0, 0.0, 0.0], 0.0, 2.0),
            camera_track([0.0, 0.0, 0.0], 6.0, 3.0),
        ]
    }

    fn bind_test_camera(origin: [f32; 3], atomic_parent: i32) -> anyhow::Result<EffectCamera> {
        let clumps = read_dff(&camera_dff(atomic_parent, &[1, 5]))?;
        let (clump, frame) = EffectCamera::find_atomic_frame(&clumps)?;
        EffectCamera::bind(clump, frame, origin, 5.0, camera_tracks())
    }

    #[test]
    fn camera_follows_first_atomic_not_camera_leaf_and_loops_at_action_duration() {
        for origin in [[0.0, 0.0, 0.0], [100.0, 50.0, -25.0]] {
            let rig = bind_test_camera(origin, 4).unwrap();
            let eye = |time| {
                let matrix = rig.matrix(time);
                std::array::from_fn::<_, 3, _>(|axis| matrix[axis][3] - rig.origin[axis])
            };
            assert_eq!(eye(2.0), [12.0, 4.0, 7.0]);
            assert_eq!(eye(4.0), [12.0, 6.0, 7.0]);
            assert_eq!(eye(6.0), [12.0, 2.0, 7.0]);
        }
    }

    #[test]
    fn camera_rejects_a_clump_with_only_a_dff_camera() {
        let clumps = read_dff(&camera_dff(4, &[])).unwrap();
        let error = EffectCamera::find_atomic_frame(&clumps).err().unwrap();
        assert_eq!(error.to_string(), "camera DFF has no atomic");
    }

    #[test]
    fn camera_rejects_a_cyclic_frame_path() {
        let error = bind_test_camera([0.0; 3], 1).err().unwrap();
        assert_eq!(error.to_string(), "cyclic camera rig");
    }
}
