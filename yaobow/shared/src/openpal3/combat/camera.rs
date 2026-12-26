use anyhow::{Context, Result, bail};
use common::store_ext::StoreExt2;
use fileformats::pal3::camera::{CameraCatalog, CameraTrack};
use radiance::{
    math::{Mat44, Vec3},
    scene::Camera,
};

use crate::openpal3::asset_manager::AssetManager;

#[derive(Debug, Clone, Copy)]
pub struct CameraPose {
    pub values: [f32; 6],
}

impl CameraPose {
    /// Native 0x41c710 derives forward/up; 0x41c630 passes eye, target
    /// and up to gbCamera::SetLookAt. Model-space X/Z reflection is global.
    pub fn apply(&self, camera: &mut Camera) -> Result<()> {
        if self.values.iter().any(|value| !value.is_finite()) {
            bail!("Invalid battle camera pose");
        }
        let [x, y, z, yaw, pitch, roll] = self.values;
        let cy = f64::from(yaw).cos();
        let cp = f64::from(pitch).cos();
        let sy = f64::from(yaw).sin() as f32;
        let sp = f64::from(pitch).sin() as f32;
        let sr = f64::from(roll).sin() as f32;
        let cr = f64::from(roll).cos() as f32;
        let forward = [(f64::from(sy) * cp) as f32, sp, (-cy * cp) as f32];
        let up = [
            (-f64::from(sr) * cy - f64::from(sp) * f64::from(sy) * f64::from(cr)) as f32,
            (f64::from(cr) * cp) as f32,
            (-f64::from(sr) * f64::from(sy) + f64::from(sp) * f64::from(cr) * cy) as f32,
        ];
        let eye = [x, y, z];
        let target: [f32; 3] =
            std::array::from_fn(|i| (f64::from(eye[i]) + 100. * f64::from(forward[i])) as f32);
        let backward = normalize(Vec3::new(
            -(eye[0] - target[0]),
            eye[1] - target[1],
            -(eye[2] - target[2]),
        ));
        let up = Vec3::new(-up[0], up[1], -up[2]);
        let right = normalize(Vec3::cross(&up, &backward));
        let up = Vec3::cross(&backward, &right);
        if backward.norm() <= f32::EPSILON || right.norm() <= f32::EPSILON {
            bail!("Degenerate battle camera orientation");
        }
        let mut matrix = Mat44::new_identity();
        for (row, values) in [
            [right.x, up.x, backward.x, -x],
            [right.y, up.y, backward.y, y],
            [right.z, up.z, backward.z, -z],
        ]
        .into_iter()
        .enumerate()
        {
            for (column, value) in values.into_iter().enumerate() {
                matrix[row][column] = value;
            }
        }
        camera.transform_mut().set_matrix(matrix);
        Ok(())
    }
}

fn normalize(vector: Vec3) -> Vec3 {
    let length =
        (f64::from(vector.x).powi(2) + f64::from(vector.y).powi(2) + f64::from(vector.z).powi(2))
            .sqrt() as f32;
    if length <= f32::EPSILON {
        return Vec3::new(0., 0., 0.);
    }
    Vec3::new(
        (f64::from(vector.x) / f64::from(length)) as f32,
        (f64::from(vector.y) / f64::from(length)) as f32,
        (f64::from(vector.z) / f64::from(length)) as f32,
    )
}

/// Native 0x504540 sets horizontal FOV=50 degrees; the gbCamera constructor
/// keeps near=50/far=6000. Preserve that 4:3 framing on wider viewports.
pub fn configure_projection(camera: &mut Camera, aspect: f32) -> Result<()> {
    if !aspect.is_finite() || aspect <= 0. {
        bail!("Invalid battle camera aspect");
    }
    camera.set_aspect(aspect);
    crate::openpal3::set_gameplay_camera_fov(camera, 50.);
    Ok(())
}

pub struct EntryCamera {
    track: CameraTrack,
    started: Option<f32>,
    last_time: Option<f32>,
    direction: Vec3,
    distance: f32,
    speed: f32,
    finished: Option<CameraPose>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Victory,
    Defeat,
}

/// Authored terminal camera only; its completion is not a battle-result gate.
pub struct EndingCamera(EntryCamera);

impl EndingCamera {
    pub(super) fn suppresses_spell_names(&self) -> Option<bool> {
        self.0.started.map(|_| self.0.suppresses_spell_names())
    }

    pub fn load(assets: &AssetManager, ending: Ending) -> Result<Self> {
        if !matches!(
            assets.game(),
            crate::GameType::PAL3 | crate::GameType::PAL3A
        ) {
            bail!("Ending camera is only verified for PAL3 and PAL3A");
        }
        let bytes = assets
            .vfs()
            .read_to_end("/basedata/basedata/cbdata/flexcam.dat")?;
        let catalog = CameraCatalog::read(&bytes)?;
        let group = catalog.group(match ending {
            Ending::Victory => 3,
            Ending::Defeat => 10,
        })?;
        if group.len() != 1 {
            bail!("Unsupported ending camera group");
        }
        Self::new(*group.first().context("Empty ending camera group")?)
    }

    fn new(mut track: CameraTrack) -> Result<Self> {
        // Native 0x506f8c changes the starting yaw by one turn, according
        // to the sign of end-start. This is not a general shortest-arc lerp.
        if track.flags[9] != 0 {
            let delta = track.end[3] - track.start[3];
            if delta > 0. {
                track.start[3] += std::f32::consts::TAU;
            } else if delta < 0. {
                track.start[3] -= std::f32::consts::TAU;
            }
            track.flags[9] = 0;
        }
        Ok(Self(EntryCamera::new(track)?))
    }

    pub fn advance_to(&mut self, time: f32) -> Result<(CameraPose, bool)> {
        self.0.advance_to(time)
    }

    pub fn update_camera(&mut self, camera: &mut Camera, time: f32) -> Result<bool> {
        self.0.update_camera(camera, time)
    }
}

impl EntryCamera {
    pub(super) fn suppresses_spell_names(&self) -> bool {
        // Native 5061a0 publishes record+64; completion does not clear it.
        self.track.flags[12] != 0
    }

    pub fn load(assets: &AssetManager) -> Result<Self> {
        if !matches!(
            assets.game(),
            crate::GameType::PAL3 | crate::GameType::PAL3A
        ) {
            bail!("Entry camera is only verified for PAL3 and PAL3A");
        }
        let bytes = assets
            .vfs()
            .read_to_end("/basedata/basedata/cbdata/flexcam.dat")?;
        let catalog = CameraCatalog::read(&bytes)?;
        // Native 0x512f19 starts group zero for the ordinary entry path.
        let group = catalog.group(0)?;
        if group.len() != 1 {
            bail!("Unsupported ordinary entry camera group");
        }
        Self::new(*group.first().context("Empty entry camera group")?)
    }

    pub fn new(track: CameraTrack) -> Result<Self> {
        if !track.duration.is_finite()
            || track.duration < 0.
            || track
                .start
                .iter()
                .chain(track.end.iter())
                .any(|value| !value.is_finite())
        {
            bail!("Invalid entry camera coordinates or duration");
        }
        if track.flags[0] == 0
            || track.flags[1] == 0
            || track.flags[3] != 0
            || track.flags[4] == 0
            || track.flags[5..12].iter().any(|value| *value != 0)
            || track.flags[13..].iter().any(|value| *value != 0)
            || track.acceleration.iter().any(|value| *value != 0.)
        {
            bail!("Unsupported entry camera mode");
        }
        let delta = Vec3::new(
            track.end[0] - track.start[0],
            track.end[1] - track.start[1],
            track.end[2] - track.start[2],
        );
        let distance =
            (f64::from(delta.x).powi(2) + f64::from(delta.y).powi(2) + f64::from(delta.z).powi(2))
                .sqrt() as f32;
        let speed = if track.duration > 0. {
            (f64::from(distance) / f64::from(track.duration)) as f32
        } else {
            0.
        };
        if !distance.is_finite() || !speed.is_finite() {
            bail!("Invalid entry camera motion");
        }
        Ok(Self {
            track,
            started: None,
            last_time: None,
            direction: normalize(delta),
            distance,
            speed,
            finished: None,
        })
    }

    pub fn initial_camera(&self, aspect: f32) -> Result<Camera> {
        let mut camera = Camera::new_with_params(50f32.to_radians(), aspect, 50., 6000.);
        configure_projection(&mut camera, aspect)?;
        CameraPose {
            values: self.track.start,
        }
        .apply(&mut camera)?;
        Ok(camera)
    }

    pub fn update_camera(&mut self, camera: &mut Camera, time: f32) -> Result<bool> {
        let aspect = camera.aspect();
        if !aspect.is_finite() || aspect <= 0. {
            bail!("Invalid battle camera aspect");
        }
        let (pose, done) = self.advance_to(time)?;
        pose.apply(camera)?;
        configure_projection(camera, aspect)?;
        Ok(done)
    }

    pub fn advance_to(&mut self, time: f32) -> Result<(CameraPose, bool)> {
        if !time.is_finite() || self.last_time.is_some_and(|last| time < last) {
            bail!("Invalid entry camera clock");
        }
        self.last_time = Some(time);
        if let Some(pose) = self.finished {
            return Ok((pose, true));
        }
        let elapsed = time - *self.started.get_or_insert(time);
        let fraction = if self.track.duration > 0. {
            (elapsed / self.track.duration).min(1.)
        } else {
            1.
        };
        let mut values: [f32; 6] = std::array::from_fn(|i| {
            self.track.start[i] + (self.track.end[i] - self.track.start[i]) * fraction
        });
        if self.track.duration == 0. {
            values = self.track.end;
        } else {
            let moved = (elapsed * self.speed).min(self.distance);
            for (i, delta) in [self.direction.x, self.direction.y, self.direction.z]
                .into_iter()
                .enumerate()
            {
                values[i] = self.track.start[i] + delta * moved;
            }
        }
        let pose = CameraPose { values };
        if fraction >= 1. {
            self.finished = Some(pose);
        }
        Ok((pose, fraction >= 1.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track() -> CameraTrack {
        let mut flags = [0; 16];
        for index in [0, 1, 2, 4] {
            flags[index] = 1;
        }
        CameraTrack {
            duration: 1.,
            start: [0., 20., 30., 0., 0., 0.],
            end: [100., 20., 30., 1., 0.5, 0.2],
            flags,
            acceleration: [0.; 4],
        }
    }

    #[test]
    fn battle_projection_preserves_43_framing_through_resize() {
        let entry = EntryCamera::new(track()).unwrap();
        let mut camera = entry.initial_camera(16. / 9.).unwrap();
        for (aspect, horizontal, vertical) in [
            (16. / 9., 63.742, 38.553),
            (4. / 3., 50., 38.553),
            (2560. / 1080., 79.317, 38.553),
            (9. / 16., 50., 79.317),
            (4. / 3., 50., 38.553),
        ] {
            camera.set_aspect(aspect);
            let projection = camera.projection_matrix();
            let fov = |axis: usize| (2. * projection[axis][axis].recip().atan()).to_degrees();
            assert!((fov(0) - horizontal).abs() < 0.002, "{}", fov(0));
            assert!((fov(1) - vertical).abs() < 0.002, "{}", fov(1));
            assert_eq!((camera.near_clip(), camera.far_clip()), (50., 6000.));
        }
    }

    #[test]
    fn entry_clock_arms_on_first_callback_and_rejects_rewind_without_losing_progress() {
        let mut camera = EntryCamera::new(track()).unwrap();
        let (first, done) = camera.advance_to(17.).unwrap();
        assert_eq!(first.values, track().start);
        assert!(!done);
        let (half, done) = camera.advance_to(17.5).unwrap();
        assert_eq!(half.values[0], 50.);
        assert!(!done);
        assert!(camera.advance_to(17.4).is_err());
        let (end, done) = camera.advance_to(18.).unwrap();
        assert_eq!(end.values, track().end);
        assert!(done);
        let (after, done) = camera.advance_to(20.).unwrap();
        assert_eq!(after.values, end.values);
        assert!(done);
    }

    #[test]
    fn invalid_or_unsupported_camera_packets_fail_before_playback() {
        for field in [3, 5, 8, 9, 13, 14] {
            let mut value = track();
            value.flags[field] = 1;
            assert!(EntryCamera::new(value).is_err());
        }
        let mut value = track();
        value.acceleration[0] = 1.;
        assert!(EntryCamera::new(value).is_err());
        value = track();
        value.end[0] = f32::NAN;
        assert!(EntryCamera::new(value).is_err());
        value = track();
        value.duration = 0.;
        let mut camera = EntryCamera::new(value).unwrap();
        let (pose, done) = camera.advance_to(17.).unwrap();
        assert_eq!(pose.values, value.end);
        assert!(done);
    }

    #[test]
    fn ending_yaw_winds_once_by_native_sign_not_by_shortest_arc() {
        for (start, end, adjusted) in [
            (3., -2., 3. - std::f32::consts::TAU),
            (-3., 2., -3. + std::f32::consts::TAU),
            (0., 0.1, std::f32::consts::TAU),
            (0., 0., 0.),
        ] {
            let mut input = track();
            input.flags[9] = 1;
            input.start[3] = start;
            input.end[3] = end;
            let mut camera = EndingCamera::new(input).unwrap();
            assert_eq!(camera.advance_to(17.).unwrap().0.values[3], adjusted);
            assert_eq!(
                camera.advance_to(17.5).unwrap().0.values[3],
                adjusted + (end - adjusted) * 0.5
            );
            assert!(camera.advance_to(17.4).is_err());
            assert!(camera.advance_to(18.).unwrap().1);
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_ENDING_ORACLE"]
    fn authored_ending_cameras_match_original_callback_frames() {
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let bytes = vfs
            .read_to_end("/basedata/basedata/cbdata/flexcam.dat")
            .unwrap();
        let catalog = CameraCatalog::read(&bytes).unwrap();
        let data: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ENDING_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut frames = 0;
        for case in data["cameras"].as_array().unwrap() {
            let input = catalog
                .group(case["group"].as_u64().unwrap() as usize)
                .unwrap()[0];
            let mut ending = EndingCamera::new(input).unwrap();
            let mut camera = ending.0.initial_camera(16. / 9.).unwrap();
            for frame in case["frames"].as_array().unwrap() {
                let (pose, done) = ending
                    .advance_to(frame["time"].as_f64().unwrap() as f32)
                    .unwrap();
                assert_eq!(done, frame["done"].as_bool().unwrap());
                for (i, value) in pose.values.iter().enumerate() {
                    let expected = frame["pose"][i].as_f64().unwrap() as f32;
                    assert!(
                        (value - expected).abs() < 0.0002,
                        "group {}, frame {frames}, component {i}: {value} != {expected}",
                        case["group"]
                    );
                }
                pose.apply(&mut camera).unwrap();
                let matrix = camera.transform().matrix();
                for row in 0..3 {
                    let forward = frame["forward"][row].as_f64().unwrap() as f32;
                    let up = frame["up"][row].as_f64().unwrap() as f32;
                    let sign = if row == 1 { -1. } else { 1. };
                    assert!((matrix[row][2] - sign * forward).abs() < 0.00002);
                    assert!((matrix[row][1] + sign * up).abs() < 0.00002);
                }
                frames += 1;
            }
        }
        assert!(frames > 0);
    }

    #[test]
    #[ignore = "requires original assets and PAL3_CAMERA_ORACLE"]
    fn authored_entry_camera_matches_original_callback_frames_and_look_at_basis() {
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        ));
        let bytes = vfs
            .read_to_end("/basedata/basedata/cbdata/flexcam.dat")
            .unwrap();
        let catalog = CameraCatalog::read(&bytes).unwrap();
        let original = catalog.group(0).unwrap()[0];
        let data: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CAMERA_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut frames = 0;
        for case in data["cases"].as_array().unwrap() {
            let mut input = original;
            input.duration = case["duration"].as_f64().unwrap() as f32;
            input.start = std::array::from_fn(|i| case["start"][i].as_f64().unwrap() as f32);
            input.end = std::array::from_fn(|i| case["end"][i].as_f64().unwrap() as f32);
            let mut entry = EntryCamera::new(input).unwrap();
            let mut camera = entry.initial_camera(4. / 3.).unwrap();
            let mut completed_pose = None;
            for frame in case["frames"].as_array().unwrap() {
                let (pose, done) = entry
                    .advance_to(frame["time"].as_f64().unwrap() as f32)
                    .unwrap();
                assert_eq!(done, frame["done"].as_bool().unwrap());
                for (index, value) in pose.values.iter().enumerate() {
                    let expected = frame["pose"][index].as_f64().unwrap() as f32;
                    assert!(
                        (value - expected).abs() < 0.0002,
                        "frame {frames}, component {index}: {value} != {expected}"
                    );
                }
                pose.apply(&mut camera).unwrap();
                let matrix = camera.transform().matrix();
                for row in 0..3 {
                    let forward = frame["forward"][row].as_f64().unwrap() as f32;
                    let up = frame["up"][row].as_f64().unwrap() as f32;
                    let sign = if row == 1 { -1. } else { 1. };
                    assert!((matrix[row][2] - sign * forward).abs() < 0.00002);
                    assert!((matrix[row][1] + sign * up).abs() < 0.00002);
                }
                if done {
                    completed_pose = Some((pose, frame["time"].as_f64().unwrap() as f32));
                }
                frames += 1;
            }
            if let Some((last, time)) = completed_pose {
                assert_eq!(entry.advance_to(time + 1.).unwrap().0.values, last.values);
            }
        }
        assert!(frames > 0);
        let entry = EntryCamera::new(original).unwrap();
        for native in data["projections"].as_array().unwrap() {
            let aspect = native["aspect"].as_f64().unwrap() as f32;
            let camera = entry.initial_camera(aspect).unwrap();
            assert_eq!(camera.near_clip(), native["near"].as_f64().unwrap() as f32);
            assert_eq!(camera.far_clip(), native["far"].as_f64().unwrap() as f32);
            for i in 0..2 {
                let expected =
                    native["diagonal"][i].as_f64().unwrap() as f32 * ((4. / 3.) / aspect).min(1.);
                assert!((camera.projection_matrix()[i][i] - expected).abs() < 0.000005);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_ending_cameras_load() {
        use crate::openpal3::scene::mechanism_tests::UnusedFactory;
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        ));
        let assets =
            AssetManager::new_for_game(Rc::new(UnusedFactory), vfs, crate::GameType::PAL3A);
        let mut entry = EntryCamera::load(&assets).expect("PAL3A EntryCamera must load");
        assert!(entry.advance_to(0.).is_ok());
        for ending in [Ending::Victory, Ending::Defeat] {
            let mut cam =
                EndingCamera::load(&assets, ending).expect("PAL3A EndingCamera must load");
            assert!(cam.advance_to(0.).is_ok());
        }
    }

    use std::rc::Rc;
}
