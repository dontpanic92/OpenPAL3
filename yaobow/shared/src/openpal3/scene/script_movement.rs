use anyhow::{Result, ensure};
use radiance::math::Vec3;

#[derive(Clone, Copy, Debug)]
pub enum ScriptMotionMode {
    Npc,
    Party,
}

#[derive(Clone, Copy, Debug)]
pub struct ScriptVelocity {
    pub current: Vec3,
    pub desired: Vec3,
    pub acceleration: Vec3,
}

impl ScriptVelocity {
    pub fn set_desired(&mut self, desired: Vec3, force: f32) {
        self.desired = desired;
        self.acceleration = Vec3::sub(&desired, &self.current);
        let magnitude = length(&self.acceleration);
        if magnitude > f64::from(force) {
            let scale = f64::from(force) / magnitude;
            self.acceleration = scaled(&self.acceleration, scale);
        }
    }

    pub fn clear(&mut self) {
        self.current = Vec3::new_zeros();
        self.desired = Vec3::new_zeros();
        // Native 4142e0 leaves acceleration for the NPC's remaining retirement-frame update.
    }

    /// Ordinary NPC/party work only; back-step skips the NPC integration branch.
    pub fn advance(&mut self, mode: ScriptMotionMode, speed: f32, delta_sec: f32) {
        self.current = match mode {
            ScriptMotionMode::Npc => {
                let integrated = Vec3::new(
                    self.current.x + self.acceleration.x * delta_sec,
                    0.,
                    (f64::from(self.current.z)
                        + f64::from(self.acceleration.z) * f64::from(delta_sec))
                        as f32,
                );
                let magnitude = length(&integrated);
                let direction = if magnitude.abs() >= f64::from(0.005_f32) {
                    Vec3::new(
                        (f64::from(integrated.x) / magnitude) as f32,
                        (f64::from(integrated.y) / magnitude) as f32,
                        (f64::from(integrated.z) / magnitude) as f32,
                    )
                } else {
                    Vec3::UP
                };
                Vec3::scalar_mul(speed, &direction)
            }
            ScriptMotionMode::Party => self.desired,
        };
        self.current.y = 0.;
    }

    /// World movement eligibility compares squared speed, not speed, against 0.005.
    pub fn candidate(&self, position: Vec3, delta_sec: f32) -> Option<Vec3> {
        let squared = f64::from(self.current.x).powi(2)
            + f64::from(self.current.y).powi(2)
            + f64::from(self.current.z).powi(2);
        (squared > f64::from(0.005_f32)).then(|| {
            let mut step = Vec3::scalar_mul(delta_sec, &self.current);
            let magnitude = length(&step);
            if magnitude > 18. {
                step = scaled(&step, 18. / magnitude);
            }
            Vec3::add(&position, &step)
        })
    }
}

#[derive(Debug)]
pub struct ScriptStraight {
    start: Vec3,
    target: Vec3,
}

impl ScriptStraight {
    /// A near request clears only the native work code; it must not clear retained velocity.
    pub fn request(position: Vec3, target: Vec3) -> Result<Option<Self>> {
        ensure!(
            [
                position.x, position.y, position.z, target.x, target.y, target.z
            ]
            .iter()
            .all(|v| v.is_finite()),
            "Nonfinite PAL3 straight-movement request"
        );
        let difference = Vec3::new(target.x - position.x, -position.y, target.z - position.z);
        if length(&difference) < 12. {
            return Ok(None);
        }
        Ok(Some(Self {
            start: Vec3::new(position.x, 0., position.z),
            target: Vec3::new(target.x, 0., target.z),
        }))
    }

    /// Native work4 steers before checking arrival, even when this produces indefinite NaNs.
    pub fn desired_velocity(&self, position: Vec3, speed: f32) -> Vec3 {
        let difference = Vec3::sub(&self.target, &position);
        let magnitude = length(&difference);
        if magnitude == 0. {
            let indefinite = f32::from_bits(0xffc00000);
            return Vec3::new(indefinite, indefinite, indefinite);
        }
        scaled(&difference, f64::from(speed) / magnitude)
    }

    pub fn reached(&self, position: Vec3) -> bool {
        let target = Vec3::sub(&self.target, &self.start);
        let traveled = Vec3::sub(&position, &self.start);
        let magnitude = length(&target);
        let stored_length = magnitude as f32;
        magnitude < f64::from(0.00005_f32) || {
            let projection = (f64::from(target.z) * f64::from(traveled.z)
                + f64::from(target.y) * f64::from(traveled.y)
                + f64::from(target.x) * f64::from(traveled.x))
                / f64::from(stored_length);
            projection >= 0. && projection - f64::from(stored_length) > f64::from(-0.1_f32)
        }
    }

    pub fn target(&self) -> Vec3 {
        self.target
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ScriptMotionPose {
    pub physical: Vec3,
    pub ground: Vec3,
    pub logical: Vec3,
    pub previous: Vec3,
}

impl ScriptMotionPose {
    fn publish(&mut self, sample_ground: &mut impl FnMut(&Vec3) -> f32) {
        self.ground = self.physical;
        self.ground.y = sample_ground(&self.physical);
        self.logical = self.ground;
        self.logical.y += 1.;
    }
}

#[derive(Debug)]
pub struct ScriptStraightMotion {
    work: Option<ScriptStraight>,
    pub velocity: ScriptVelocity,
    speed: f32,
    force: f32,
}

impl ScriptStraightMotion {
    pub fn new(velocity: ScriptVelocity) -> Self {
        Self {
            work: None,
            velocity,
            speed: 0.,
            force: 0.,
        }
    }

    pub fn request(&mut self, position: Vec3, target: Vec3, speed: f32, force: f32) -> Result<()> {
        let work = ScriptStraight::request(position, target)?;
        if work.is_some() {
            self.speed = speed;
            self.force = force;
        }
        self.work = work;
        Ok(())
    }

    pub fn active(&self) -> bool {
        self.work.is_some()
    }

    pub fn stop(&mut self) {
        self.work = None;
        self.speed = 0.;
        self.force = 0.;
        self.velocity.clear();
    }

    pub fn advance(
        &mut self,
        pose: &mut ScriptMotionPose,
        mode: ScriptMotionMode,
        delta_sec: f32,
        height_locked: bool,
        mut can_move: impl FnMut(Vec3) -> bool,
        mut sample_ground: impl FnMut(&Vec3) -> f32,
    ) {
        if let Some(work) = &self.work {
            self.velocity
                .set_desired(work.desired_velocity(pose.physical, self.speed), self.force);
            if work.reached(pose.physical) {
                let target = work.target();
                self.stop();
                // Native work4 snaps before the enclosing frame snapshots the height guard.
                pose.previous = target;
                if can_move(target) {
                    pose.physical = target;
                    if !height_locked {
                        pose.publish(&mut sample_ground);
                    }
                }
            }
            if matches!(mode, ScriptMotionMode::Npc) || self.active() {
                self.velocity.advance(mode, self.speed, delta_sec);
            }
        }
        self.velocity.current.y = 0.;
        if let Some(candidate) = self.velocity.candidate(pose.physical, delta_sec) {
            let before = *pose;
            pose.previous = candidate;
            if can_move(candidate) {
                pose.physical = candidate;
                if !height_locked {
                    pose.publish(&mut sample_ground);
                    if (f64::from(pose.logical.y) - f64::from(before.logical.y)).abs() > 45. {
                        pose.physical = before.physical;
                        pose.ground = before.ground;
                        pose.logical = before.logical;
                        self.stop();
                    }
                }
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct ScriptBackStep {
    start: Vec3,
    target: Vec3,
    velocity: Vec3,
    active: bool,
}

fn length(v: &Vec3) -> f64 {
    (f64::from(v.x).powi(2) + f64::from(v.y).powi(2) + f64::from(v.z).powi(2)).sqrt()
}

fn scaled(v: &Vec3, factor: f64) -> Vec3 {
    Vec3::new(
        (f64::from(v.x) * factor) as f32,
        (f64::from(v.y) * factor) as f32,
        (f64::from(v.z) * factor) as f32,
    )
}

impl ScriptBackStep {
    pub fn new(position: Vec3, direction: Vec3, distance: f32) -> Self {
        Self {
            start: Vec3::new(position.x, 0., position.z),
            // Native x87 keeps the X product live, but spills Z before addition.
            target: Vec3::new(
                (f64::from(direction.x) * f64::from(distance) + f64::from(position.x)) as f32,
                0.,
                direction.z * distance + position.z,
            ),
            velocity: Vec3::scalar_mul(70., &direction),
            active: true,
        }
    }

    pub fn active(&self) -> bool {
        self.active
    }

    pub fn advance(&mut self, position: Vec3, delta_sec: f32) -> Option<Vec3> {
        if !self.active {
            return None;
        }
        let target = Vec3::sub(&self.target, &self.start);
        let traveled = Vec3::sub(&position, &self.start);
        let distance = length(&target);
        let stored_length = distance as f32;
        let reached = distance < f64::from(0.00005_f32) || {
            let projection = (f64::from(target.z) * f64::from(traveled.z)
                + f64::from(target.y) * f64::from(traveled.y)
                + f64::from(target.x) * f64::from(traveled.x))
                / f64::from(stored_length);
            projection >= 0. && projection - f64::from(stored_length) > f64::from(-0.1_f32)
        };
        if reached {
            self.active = false;
            return None;
        }
        let mut step = Vec3::scalar_mul(delta_sec, &self.velocity);
        let step_length = length(&step);
        if step_length > 18. {
            let factor = 18. / step_length;
            step = Vec3::new(
                (f64::from(step.x) * factor) as f32,
                (f64::from(step.y) * factor) as f32,
                (f64::from(step.z) * factor) as f32,
            );
        }
        Some(Vec3::add(&position, &step))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(v: Vec3) -> [u32; 3] {
        [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
    }

    fn velocity(current: Vec3) -> ScriptVelocity {
        ScriptVelocity {
            current,
            desired: current,
            acceleration: Vec3::new_zeros(),
        }
    }

    #[test]
    fn script_velocity_preserves_native_npc_and_party_turning_differences() {
        let mut npc = velocity(Vec3::new(0., 0., -70.));
        npc.set_desired(Vec3::new(0., 0., 80.), 800.);
        let mut party = npc;
        npc.advance(ScriptMotionMode::Npc, 80., 0.125);
        party.advance(ScriptMotionMode::Party, 80., 0.125);
        assert_eq!(npc.current.z, -80.);
        assert_eq!(party.current.z, 80.);
        let mut small = velocity(Vec3::new_zeros());
        small.set_desired(Vec3::new(0., 0., 80.), 0.01);
        small.advance(ScriptMotionMode::Npc, 80., 0.125);
        assert_eq!(bits(small.current), [0; 3]);
        assert_eq!(small.desired.z, 80.);
    }

    #[test]
    fn script_velocity_uses_squared_eligibility_and_capped_displacement() {
        let mut state = velocity(Vec3::new(0.05, 0., 0.));
        assert!(state.candidate(Vec3::new_zeros(), 0.125).is_none());
        state.current.z = 0.05;
        assert!(state.candidate(Vec3::new_zeros(), 0.125).is_some());
        state.current = Vec3::new(30., 0., 40.);
        assert_eq!(
            bits(state.candidate(Vec3::new(5., 20., 7.), 1.).unwrap()),
            bits(Vec3::new(15.8, 20., 21.4))
        );
        state.current.x = f32::NAN;
        assert!(state.candidate(Vec3::new_zeros(), 1.).is_none());
    }

    #[test]
    fn script_straight_near_request_does_not_stop_existing_drift() {
        let position = Vec3::new_zeros();
        let state = velocity(Vec3::new(0., 0., -70.));
        assert!(
            ScriptStraight::request(position, Vec3::new(0., 999., 1.))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            bits(state.candidate(position, 0.125).unwrap()),
            bits(Vec3::new(0., 0., -8.75))
        );
        assert!(
            ScriptStraight::request(position, Vec3::new(0., 0., 12.))
                .unwrap()
                .is_some()
        );
        let elevated = Vec3::new(0., 30., 0.);
        assert!(
            ScriptStraight::request(elevated, position)
                .unwrap()
                .unwrap()
                .reached(elevated)
        );
    }

    #[test]
    fn script_straight_steers_before_exact_arrival_and_preserves_retired_acceleration() {
        let work = ScriptStraight::request(Vec3::new_zeros(), Vec3::new(0., 0., 75.))
            .unwrap()
            .unwrap();
        let mut state = velocity(Vec3::new(0., 0., 25.));
        let desired = work.desired_velocity(work.target(), 25.);
        assert_eq!(bits(desired), [0xffc00000; 3]);
        state.set_desired(desired, 800.);
        assert!(work.reached(work.target()));
        state.clear();
        state.advance(ScriptMotionMode::Npc, 0., 0.5);
        assert_eq!(bits(state.current), [0; 3]);
        assert_eq!(bits(state.desired), [0; 3]);
        assert!(state.acceleration.x.is_nan() && state.acceleration.z.is_nan());
        assert!(state.candidate(work.target(), 0.5).is_none());
    }

    #[test]
    fn straight_motion_height_guard_uses_logical_pose_and_retains_rejected_candidate() {
        for height in [56., 56.00001] {
            let mut pose = ScriptMotionPose {
                physical: Vec3::new(10., 0., 30.),
                ground: Vec3::new_zeros(),
                logical: Vec3::new(10., height, 30.),
                previous: Vec3::new_zeros(),
            };
            let before = pose;
            let mut motion = ScriptStraightMotion::new(velocity(Vec3::new_zeros()));
            motion
                .request(pose.physical, Vec3::new(80., 999., 150.), 80., 800.)
                .unwrap();
            motion.advance(
                &mut pose,
                ScriptMotionMode::Npc,
                0.125,
                false,
                |_| true,
                |_| 10.,
            );
            assert_ne!(bits(pose.previous), bits(before.physical));
            if height == 56. {
                assert!(motion.active());
                assert_eq!(pose.physical.y, 0.);
                assert_eq!(pose.ground.y, 10.);
                assert_eq!(pose.logical.y, 11.);
            } else {
                assert!(!motion.active());
                assert_eq!(bits(pose.physical), bits(before.physical));
                assert_eq!(bits(pose.ground), bits(before.ground));
                assert_eq!(bits(pose.logical), bits(before.logical));
                assert_eq!(bits(motion.velocity.current), [0; 3]);
            }
        }
    }

    #[test]
    fn straight_motion_final_snap_publishes_before_the_frame_height_guard() {
        for accepted in [false, true] {
            let start = Vec3::new(10., 0., 30.);
            let target = Vec3::new(80., 0., 150.);
            let mut motion = ScriptStraightMotion::new(velocity(Vec3::new_zeros()));
            motion.request(start, target, 80., 800.).unwrap();
            let mut pose = ScriptMotionPose {
                physical: Vec3::new(80., 0., 151.),
                ground: Vec3::new_zeros(),
                logical: Vec3::new(10., -45.5, 30.),
                previous: start,
            };
            let before = pose;
            motion.advance(
                &mut pose,
                ScriptMotionMode::Npc,
                0.,
                false,
                |_| accepted,
                |_| 110.,
            );
            assert!(!motion.active());
            assert_eq!(bits(pose.previous), bits(target));
            assert_eq!(
                bits(pose.physical),
                bits(if accepted { target } else { before.physical })
            );
            assert_eq!(pose.logical.y, if accepted { 111. } else { -45.5 });
        }
    }

    #[test]
    fn straight_motion_near_requests_retain_drift_and_height_locks_skip_publication() {
        let mut motion = ScriptStraightMotion::new(velocity(Vec3::new(0., 0., -70.)));
        let position = Vec3::new(10., 0., 30.);
        motion
            .request(position, Vec3::new(10., 999., 31.), 200., 1200.)
            .unwrap();
        assert!(!motion.active());
        let mut pose = ScriptMotionPose {
            physical: position,
            ground: Vec3::new_zeros(),
            logical: Vec3::new(10., -45.5, 30.),
            previous: position,
        };
        let before = pose;
        motion.advance(
            &mut pose,
            ScriptMotionMode::Npc,
            0.125,
            true,
            |_| true,
            |_| panic!("height-locked movement must not sample ground"),
        );
        assert_eq!(pose.physical.z, 21.25);
        assert_eq!(bits(pose.logical), bits(before.logical));
        assert_eq!(bits(pose.ground), bits(before.ground));
        assert_eq!(motion.velocity.current.z, -70.);
    }

    #[test]
    #[ignore = "requires PAL3_STRAIGHT_GROUND_ORACLE from local original actor/terrain controls"]
    fn straight_motion_matches_original_terrain_pose_and_retirement_frames() {
        use crate::openpal3::loaders::nav_loader::{NavFile, NavMap, NavMapPoint};
        use crate::openpal3::scene::scene::Nav;
        use serde_json::Value;

        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_STRAIGHT_GROUND_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let scalar = |v: &Value| v.as_f64().unwrap() as f32;
        let point = |v: &Value| Vec3::new(scalar(&v[0]), scalar(&v[1]), scalar(&v[2]));
        let pose_from = |v: &Value| ScriptMotionPose {
            physical: point(&v["position"]),
            ground: point(&v["ground"]),
            logical: point(&v["logical"]),
            previous: point(&v["previous"]),
        };
        let check = |pose: &ScriptMotionPose, motion: &ScriptStraightMotion, expected: &Value| {
            let state = &expected["state"];
            for (actual, name) in [
                (pose.physical, "position"),
                (pose.ground, "ground"),
                (pose.logical, "logical"),
                (pose.previous, "previous"),
                (motion.velocity.current, "velocity"),
                (motion.velocity.desired, "desired"),
                (motion.velocity.acceleration, "acceleration"),
            ] {
                assert_eq!(
                    bits(actual),
                    bits(point(&state[name])),
                    "{name}: {expected}"
                );
            }
            assert_eq!(motion.active(), state["movement"] == 4, "{expected}");
            assert_eq!(motion.speed, scalar(&state["speed"]), "{expected}");
            assert_eq!(motion.force, scalar(&state["force"]), "{expected}");
            assert_eq!(
                bits(pose.physical),
                bits(point(&expected["saved_position"])),
                "{expected}"
            );
        };
        for case in native["journeys"]
            .as_array()
            .unwrap()
            .iter()
            .chain(native["boundaries"].as_array().unwrap())
        {
            let before = &case["before"]["state"];
            let mut pose = pose_from(before);
            let mut motion = ScriptStraightMotion::new(ScriptVelocity {
                current: point(&before["velocity"]),
                desired: point(&before["desired"]),
                acceleration: point(&before["acceleration"]),
            });
            let party = case["primary"] == 2;
            let running = case["mode"] == 2;
            motion
                .request(
                    pose.physical,
                    point(&case["target"]),
                    if running {
                        200.
                    } else if party {
                        100.
                    } else {
                        80.
                    },
                    if running { 1200. } else { 800. },
                )
                .unwrap();
            check(&pose, &motion, &case["requested"]);
            let step = scalar(&case["step"]);
            let nav = Nav::new(
                NavFile {
                    version: 2,
                    maps: vec![NavMap {
                        layer_triggers: None,
                        max_coord: Vec3::new(579.25, 0., 583.75),
                        min_coord: Vec3::new(-192., 0., -192.),
                        width: 64,
                        height: 64,
                        map: (0..64)
                            .map(|z| {
                                vec![
                                    NavMapPoint {
                                        height: if z >= 22 { 10. + step } else { 10. },
                                        distance_to_border: 2,
                                    };
                                    64
                                ]
                            })
                            .collect(),
                    }],
                    unknown2: vec![],
                },
                true,
            );
            for frame in case["frames"].as_array().unwrap() {
                let mut candidates = vec![];
                motion.advance(
                    &mut pose,
                    if party {
                        ScriptMotionMode::Party
                    } else {
                        ScriptMotionMode::Npc
                    },
                    scalar(&case["delta"]),
                    case["locked"] == true,
                    |candidate| {
                        candidates.push(bits(candidate));
                        case["accept"] == true
                    },
                    |position| nav.role_ground_height(0, position),
                );
                check(&pose, &motion, frame);
                let expected: Vec<_> = frame["candidates"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| bits(point(v)))
                    .collect();
                assert_eq!(candidates, expected, "{frame}");
            }
        }
        for case in native["snaps"].as_array().unwrap() {
            let before = &case["before"]["state"];
            let mut pose = pose_from(before);
            let mut motion = ScriptStraightMotion::new(ScriptVelocity {
                current: point(&before["velocity"]),
                desired: point(&before["desired"]),
                acceleration: point(&before["acceleration"]),
            });
            motion
                .request(
                    Vec3::new(10., 0., 30.),
                    point(&before["target"]),
                    if case["primary"] == 2 { 100. } else { 80. },
                    800.,
                )
                .unwrap();
            let mut candidates = vec![];
            motion.advance(
                &mut pose,
                if case["primary"] == 2 {
                    ScriptMotionMode::Party
                } else {
                    ScriptMotionMode::Npc
                },
                0.,
                false,
                |candidate| {
                    candidates.push(bits(candidate));
                    case["accept"] == true
                },
                |_| 110.,
            );
            check(&pose, &motion, &case["after"]);
            let expected: Vec<_> = case["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| bits(point(v)))
                .collect();
            assert_eq!(candidates, expected, "{case}");
        }
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_MOTION_ORACLE from local original motion frame controls"]
    fn script_motion_matches_original_frame_transitions() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_MOTION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let scalar = |v: &serde_json::Value| f32::from_bits(v.as_u64().unwrap() as u32);
        let vector = |v: &serde_json::Value| Vec3::new(scalar(&v[0]), scalar(&v[1]), scalar(&v[2]));
        let point = |v: &serde_json::Value| {
            Vec3::new(
                v[0].as_f64().unwrap() as f32,
                v[1].as_f64().unwrap() as f32,
                v[2].as_f64().unwrap() as f32,
            )
        };
        for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let snapshots = case["snapshots"].as_array().unwrap();
            let mut state = ScriptVelocity {
                current: vector(&snapshots[0]["velocity"]),
                desired: vector(&snapshots[0]["saved_velocity"]),
                acceleration: vector(&snapshots[0]["acceleration"]),
            };
            let path = case["path"].as_array().unwrap();
            let straight = if case["function"] == "0x412b60" {
                let work =
                    ScriptStraight::request(point(&path[0]), point(path.last().unwrap())).unwrap();
                assert_eq!(work.is_some(), snapshots[0]["work"] == 4, "{case}");
                work
            } else {
                None
            };
            let mode = if case["primary"] == 1 {
                ScriptMotionMode::Npc
            } else {
                assert_eq!(case["primary"], 2);
                ScriptMotionMode::Party
            };
            let delta = scalar(&case["delta"]);
            for (i, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
                let before = &snapshots[i];
                let after = &snapshots[i + 1];
                let context = format!("case {case_index} frame {i}");
                let mut candidates = vec![];
                let mut position = vector(&before["position"]);
                if before["gate"] == 1 {
                    for steering in frame["steering"].as_array().unwrap() {
                        let desired = vector(&steering["velocity"]);
                        if let Some(work) = &straight {
                            assert_eq!(
                                bits(work.desired_velocity(position, scalar(&before["speed"]))),
                                bits(desired),
                                "{context}"
                            );
                            assert_eq!(work.reached(position), after["work"] == 0, "{context}");
                        }
                        state.set_desired(desired, scalar(&steering["force"]));
                    }
                    if before["work"] != 0 && after["work"] == 0 {
                        state.clear();
                        let snap = if let Some(work) = &straight {
                            Some(work.target())
                        } else if case["pending"] == 1 && case["visible"] == 0 {
                            None
                        } else {
                            Some(point(path.last().unwrap()))
                        };
                        if let Some(snap) = snap {
                            candidates.push(bits(snap));
                            if case["accept"] == true {
                                position = snap;
                            }
                        }
                    }
                    if before["work"] != 0
                        && (matches!(mode, ScriptMotionMode::Npc) || after["work"] != 0)
                    {
                        state.advance(mode, scalar(&after["speed"]), delta);
                    }
                    state.current.y = 0.;
                    if let Some(candidate) = state.candidate(position, delta) {
                        candidates.push(bits(candidate));
                        if case["accept"] == true {
                            position = candidate;
                        }
                    }
                }
                assert_eq!(
                    bits(state.current),
                    bits(vector(&after["velocity"])),
                    "{context}"
                );
                assert_eq!(
                    bits(state.desired),
                    bits(vector(&after["saved_velocity"])),
                    "{context}"
                );
                assert_eq!(
                    bits(state.acceleration),
                    bits(vector(&after["acceleration"])),
                    "{context}"
                );
                assert_eq!(
                    bits(position),
                    bits(vector(&after["position"])),
                    "{context}"
                );
                let expected: Vec<_> = frame["candidates"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| bits(vector(v)))
                    .collect();
                assert_eq!(candidates, expected, "{context}");
            }
        }
    }

    #[test]
    fn back_step_arrival_uses_stored_length_at_the_strict_tolerance() {
        let position = Vec3::new_zeros();
        let direction = Vec3::new(-0.25881904, -0., -0.9659258);
        let mut work = ScriptBackStep::new(position, direction, 0.1);
        assert!(length(&work.target) < f64::from(0.1_f32));
        assert!(work.advance(position, 0.).is_some());
        assert!(work.active());
        assert!(work.advance(work.target, 0.).is_none());
    }

    #[test]
    fn back_step_is_capped_and_retires_on_the_following_tick_without_snapping() {
        let mut work = ScriptBackStep::new(Vec3::new(0., 0., 0.), Vec3::new(0., 0., -1.), 10.);
        let position = work.advance(Vec3::new(0., 0., 0.), 1.).unwrap();
        assert_eq!(position.z, -18.);
        assert!(work.active());
        assert!(work.advance(position, 0.).is_none());
        assert!(!work.active());
        let mut work = ScriptBackStep::new(Vec3::new(0., 0., 0.), Vec3::new(0., 0., -1.), -10.);
        assert_eq!(work.advance(Vec3::new(0., 0., 0.), 1.).unwrap().z, -18.);
        assert!(work.advance(Vec3::new(0., 0., -18.), 1.).is_some());
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_ROLE_MOVEMENT_WORLD_ORACLE from local original actor updates"]
    fn back_step_matches_original_world_trajectories_and_collision_rejection() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_ROLE_MOVEMENT_WORLD_ORACLE").unwrap())
                .unwrap(),
        )
        .unwrap();
        let f = |value: &serde_json::Value| f32::from_bits(value.as_u64().unwrap() as u32);
        let check = |position: &Vec3, work: &ScriptBackStep, snapshot: &serde_json::Value| {
            assert_eq!(
                position.x.to_bits() as u64,
                snapshot["position"][0].as_u64().unwrap()
            );
            assert_eq!(
                position.y.to_bits() as u64,
                snapshot["position"][1].as_u64().unwrap()
            );
            assert_eq!(
                position.z.to_bits() as u64,
                snapshot["position"][2].as_u64().unwrap()
            );
            assert_eq!(work.active(), snapshot["work"] == 8);
        };
        for case in native["worlds"]
            .as_array()
            .unwrap()
            .iter()
            .chain(native["gated"].as_array().unwrap())
        {
            let yaw = f64::from(f(&case["yaw"])) * f64::from(0.01745329238474369_f32);
            let direction = Vec3::new(-(yaw.sin() as f32), -0., -(yaw.cos() as f32));
            let mut work =
                ScriptBackStep::new(Vec3::new(0., 0., 0.), direction, f(&case["distance"]));
            let mut position = Vec3::new(0., 0., 0.);
            for snapshot in &case["snapshots"].as_array().unwrap()[1..] {
                if case["gate"] == 1 {
                    if let Some(candidate) = work.advance(position, f(&case["delta"])) {
                        if case["accept"] == true {
                            position = candidate;
                        }
                    }
                }
                check(&position, &work, snapshot);
            }
        }
    }
}
