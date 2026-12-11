use anyhow::{Result, ensure};
use radiance::math::Vec3;

use super::{
    ScriptFollowPlan, ScriptFollowState, ScriptFollowSteering, ScriptRoute, ScriptRouteSteering,
};

#[derive(Debug)]
pub enum ScriptFollowPath {
    Near,
    Route(ScriptRoute),
    Failed,
}

/// Scene-owned visibility/search queries; callbacks must not reenter the movement owner.
pub trait ScriptFollowPlanner {
    fn visible(&self, position: Vec3, target: Vec3, layer: u32) -> bool;
    fn rebuild(&self, position: Vec3, target: Vec3, layer: u32) -> Result<ScriptFollowPath>;
}

#[cfg(test)]
pub(super) struct TestFollowPlanner {
    pub terrain: String,
    pub clearance: u8,
    pub events: std::cell::RefCell<Vec<&'static str>>,
}

#[cfg(test)]
impl TestFollowPlanner {
    fn coord(position: Vec3) -> (i32, i32) {
        (
            (position.x / 12.).trunc() as i32,
            (position.z / 12.).trunc() as i32,
        )
    }

    fn cell(&self, start: (i32, i32), (x, z): (i32, i32)) -> Option<super::ScriptPathCell> {
        if !(0..8).contains(&x) || !(0..8).contains(&z) {
            return None;
        }
        let blocked =
            (self.terrain == "wall" && x == 3) || (self.terrain == "start" && (x, z) == start);
        Some(super::ScriptPathCell::from_object(
            if blocked { 0 } else { self.clearance },
            None,
        ))
    }
}

#[cfg(test)]
impl ScriptFollowPlanner for TestFollowPlanner {
    fn visible(&self, position: Vec3, target: Vec3, _layer: u32) -> bool {
        self.events.borrow_mut().push("visibility");
        let start = Self::coord(position);
        super::script_line_visible(start, Self::coord(target), |point| self.cell(start, point))
    }

    fn rebuild(&self, position: Vec3, target: Vec3, _layer: u32) -> Result<ScriptFollowPath> {
        self.events.borrow_mut().push("plan");
        let x = f64::from(target.x) - f64::from(position.x);
        let z = f64::from(target.z) - f64::from(position.z);
        if x * x + z * z + f64::from(position.y).powi(2) < 144. {
            return Ok(ScriptFollowPath::Near);
        }
        let start = Self::coord(position);
        let Some(path) =
            super::find_script_path(start, Self::coord(target), |point| self.cell(start, point))?
        else {
            return Ok(ScriptFollowPath::Failed);
        };
        Ok(ScriptFollowPath::Route(ScriptRoute::new(
            &path
                .into_iter()
                .map(|(x, z)| Vec3::new(x as f32 * 12. + 6., 0., z as f32 * 12. + 6.))
                .collect::<Vec<_>>(),
        )?))
    }
}

pub(super) fn locomotion_animation(
    model: &str,
    kind: u8,
    mode: i32,
) -> (Option<&'static str>, &'static str, f32) {
    let prefix = model.as_bytes().first().copied();
    if prefix == Some(b'1') {
        let clip = match mode {
            1 => "c02",
            2 => "c03",
            3 => "c15",
            _ => "c01",
        };
        return (None, clip, 1.);
    }
    let moving_tag = matches!(kind, 0 | 1 | 2 | 4) && matches!(mode, 1 | 2);
    let fallback = if moving_tag { "z3" } else { "z1" };
    let preferred = (prefix != Some(b'2')).then_some(if moving_tag { "z4" } else { "z0" });
    (preferred, fallback, if mode == 2 { 2.4 } else { 1. })
}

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
    pub fn grid_target(position: Vec3, origin: Vec3, cell: (i32, i32)) -> Result<Option<Vec3>> {
        let x = (f64::from(position.x) - f64::from(origin.x)) / 12.;
        let z = (f64::from(position.z) - f64::from(origin.z)) / 12.;
        ensure!(
            x.is_finite()
                && z.is_finite()
                && x.trunc() >= f64::from(i32::MIN)
                && x.trunc() <= f64::from(i32::MAX)
                && z.trunc() >= f64::from(i32::MIN)
                && z.trunc() <= f64::from(i32::MAX),
            "Invalid PAL3 role grid position"
        );
        if (x as i32, z as i32) == cell {
            return Ok(None);
        }
        Ok(Some(Vec3::new(
            ((f64::from(cell.0) + 0.5) * 12. + f64::from(origin.x)) as f32,
            0.,
            ((f64::from(cell.1) + 0.5) * 12. + f64::from(origin.z)) as f32,
        )))
    }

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
        reached_target(self.start, self.target, position)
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
    pub fn place(
        &mut self,
        target: Vec3,
        height_locked: bool,
        mut sample_ground: impl FnMut(&Vec3) -> f32,
    ) {
        self.logical = target;
        self.physical.x = target.x;
        self.physical.z = target.z;
        self.previous = self.physical;
        if !height_locked {
            self.publish(&mut sample_ground);
        }
    }

    fn publish(&mut self, sample_ground: &mut impl FnMut(&Vec3) -> f32) {
        self.ground = self.physical;
        self.ground.y = sample_ground(&self.physical);
        self.logical = self.ground;
        self.logical.y += 1.;
    }
}

#[derive(Debug)]
pub struct ScriptStraightMotion {
    work: Option<Vec3>,
    back_step: Option<Vec3>,
    route: Option<ScriptRoute>,
    follow: ScriptFollowState,
    pub velocity: ScriptVelocity,
    speed: f32,
    force: f32,
}

impl ScriptStraightMotion {
    pub fn new(velocity: ScriptVelocity) -> Self {
        Self {
            work: None,
            back_step: None,
            route: None,
            follow: ScriptFollowState::default(),
            velocity,
            speed: 0.,
            force: 0.,
        }
    }

    pub fn request(&mut self, position: Vec3, target: Vec3, speed: f32, force: f32) -> Result<()> {
        let work = ScriptStraight::request(position, target)?;
        if let Some(work) = &work {
            self.speed = speed;
            self.force = force;
            self.follow.target = work.target;
        }
        self.work = work.map(|work| work.start);
        self.back_step = None;
        self.route = None;
        Ok(())
    }

    pub fn request_route(&mut self, route: ScriptRoute, speed: f32, force: f32) {
        self.work = None;
        self.back_step = None;
        self.route = Some(route);
        self.speed = speed;
        self.force = force;
    }

    pub fn request_follow(
        &mut self,
        position: Vec3,
        target: Vec3,
        source_layer: u32,
        target_layer: u32,
        forced: bool,
        settings: [f32; 2],
        planner: &dyn ScriptFollowPlanner,
    ) -> Result<()> {
        ensure!(
            source_layer == target_layer,
            "PAL3 cross-layer follow requires verified portal routing"
        );
        ensure!(
            [
                position.x,
                position.y,
                position.z,
                target.x,
                target.y,
                target.z,
                settings[0],
                settings[1]
            ]
            .into_iter()
            .all(f32::is_finite),
            "Nonfinite PAL3 follow request"
        );
        let mut follow = self.follow;
        let decision = follow.request(
            target,
            target_layer,
            self.route.is_some(),
            true,
            forced,
            || planner.visible(position, target, target_layer),
        );
        match decision {
            ScriptFollowPlan::Direct => {
                let route = ScriptRoute::new(&[position, target])?;
                self.follow = follow;
                self.route = Some(route);
            }
            ScriptFollowPlan::Retain => self.follow = follow,
            ScriptFollowPlan::Rebuild => {
                let path = planner.rebuild(position, target, target_layer)?;
                self.follow = follow;
                match path {
                    ScriptFollowPath::Near => {}
                    ScriptFollowPath::Route(route) => {
                        self.request_route(route, settings[0], settings[1]);
                    }
                    ScriptFollowPath::Failed => self.retire(),
                }
            }
        }
        Ok(())
    }

    pub fn request_back_step(&mut self, position: Vec3, direction: Vec3, distance: f32) {
        let work = ScriptBackStep::new(position, direction, distance);
        self.velocity.current = work.velocity;
        self.velocity.desired = work.velocity;
        self.work = None;
        self.follow.target = work.target;
        self.back_step = Some(work.start);
        self.route = None;
    }

    pub fn request_grid(
        &mut self,
        position: Vec3,
        origin: Vec3,
        cell: (i32, i32),
        speed: f32,
        force: f32,
    ) -> Result<()> {
        if let Some(target) = ScriptStraight::grid_target(position, origin, cell)? {
            self.request(position, target, speed, force)?;
        }
        Ok(())
    }

    pub fn active(&self) -> bool {
        self.work.is_some() || self.back_step.is_some() || self.route.is_some()
    }

    pub fn stop(&mut self) {
        self.retire();
        self.follow.stop();
    }

    pub(super) fn release_scene_route(&mut self) {
        self.route = None;
        self.follow.stop();
    }

    pub(super) fn retire(&mut self) {
        self.work = None;
        self.back_step = None;
        self.route = None;
        self.speed = 0.;
        self.force = 0.;
        self.velocity.clear();
    }

    pub fn stop_at(&mut self, pose: &mut ScriptMotionPose) {
        self.stop();
        pose.previous = pose.physical;
    }

    pub fn advance(
        &mut self,
        pose: &mut ScriptMotionPose,
        mode: ScriptMotionMode,
        delta_sec: f32,
        height_locked: bool,
        can_move: impl FnMut(Vec3) -> bool,
        sample_ground: impl FnMut(&Vec3) -> f32,
    ) {
        self.advance_with_height_guard(
            pose,
            mode,
            delta_sec,
            height_locked,
            true,
            can_move,
            sample_ground,
        );
    }

    /// Uses zero forward; route callers should supply the actor basis explicitly.
    pub fn advance_with_height_guard(
        &mut self,
        pose: &mut ScriptMotionPose,
        mode: ScriptMotionMode,
        delta_sec: f32,
        height_locked: bool,
        height_guard: bool,
        can_move: impl FnMut(Vec3) -> bool,
        sample_ground: impl FnMut(&Vec3) -> f32,
    ) -> bool {
        self.advance_with_forward_height_guard(
            pose,
            mode,
            delta_sec,
            height_locked,
            height_guard,
            Vec3::new_zeros(),
            can_move,
            sample_ground,
        )
    }

    /// Without a navigation owner, retain the target layer; live callers must supply their source layer.
    pub fn advance_with_forward_height_guard(
        &mut self,
        pose: &mut ScriptMotionPose,
        mode: ScriptMotionMode,
        delta_sec: f32,
        height_locked: bool,
        height_guard: bool,
        forward: Vec3,
        can_move: impl FnMut(Vec3) -> bool,
        sample_ground: impl FnMut(&Vec3) -> f32,
    ) -> bool {
        self.advance_with_follow_navigation(
            pose,
            mode,
            delta_sec,
            height_locked,
            height_guard,
            forward,
            self.follow.layer,
            None,
            can_move,
            sample_ground,
        )
    }

    pub fn advance_with_follow_navigation(
        &mut self,
        pose: &mut ScriptMotionPose,
        mode: ScriptMotionMode,
        delta_sec: f32,
        height_locked: bool,
        height_guard: bool,
        forward: Vec3,
        layer: u32,
        planner: Option<&dyn ScriptFollowPlanner>,
        mut can_move: impl FnMut(Vec3) -> bool,
        mut sample_ground: impl FnMut(&Vec3) -> f32,
    ) -> bool {
        let mut rolled_back = false;
        if self.follow.tracking && layer != self.follow.layer {
            self.retire();
        }
        if let Some(route) = &self.route {
            let steering = if self.follow.tracking {
                route.steer_follow(
                    pose.physical,
                    forward,
                    self.speed,
                    true,
                    false,
                    self.follow.target,
                )
            } else {
                route
                    .steer(pose.physical, forward, self.speed, true, false)
                    .map(ScriptFollowSteering::Movement)
            };
            match steering {
                Ok(ScriptFollowSteering::Movement(ScriptRouteSteering::Velocity(desired))) => {
                    self.velocity.set_desired(desired, self.force);
                }
                Ok(ScriptFollowSteering::Movement(ScriptRouteSteering::Finished(target))) => {
                    if let Some(target) = target {
                        pose.previous = target;
                        if can_move(target) {
                            pose.physical = target;
                            if !height_locked {
                                pose.publish(&mut sample_ground);
                            }
                        }
                    }
                    self.retire();
                }
                Ok(ScriptFollowSteering::Refresh) => {
                    if planner.is_none_or(|planner| {
                        self.request_follow(
                            pose.physical,
                            self.follow.target,
                            layer,
                            self.follow.layer,
                            true,
                            [self.speed, self.force],
                            planner,
                        )
                        .is_err()
                    }) {
                        self.retire();
                    }
                }
                Err(_) => self.retire(),
            }
            if matches!(mode, ScriptMotionMode::Npc) || self.active() {
                self.velocity.advance(mode, self.speed, delta_sec);
            }
        } else if let Some(start) = self.back_step {
            if reached_target(start, self.follow.target, pose.physical) {
                // Work8 retirement clears velocity, but unlike 4142e0 retains speed/force.
                self.back_step = None;
                self.velocity.clear();
                if matches!(mode, ScriptMotionMode::Npc) {
                    self.velocity.advance(mode, self.speed, delta_sec);
                }
            }
        } else if let Some(start) = self.work {
            let work = ScriptStraight {
                start,
                target: self.follow.target,
            };
            self.velocity
                .set_desired(work.desired_velocity(pose.physical, self.speed), self.force);
            if work.reached(pose.physical) {
                let target = work.target();
                self.retire();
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
                    if height_guard
                        && (f64::from(pose.logical.y) - f64::from(before.logical.y)).abs() > 45.
                    {
                        pose.physical = before.physical;
                        pose.ground = before.ground;
                        pose.logical = before.logical;
                        self.retire();
                        rolled_back = true;
                    }
                }
            }
        }
        rolled_back
    }
}

#[derive(Debug)]
struct ScriptBackStep {
    start: Vec3,
    target: Vec3,
    velocity: Vec3,
    #[cfg(test)]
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

fn reached_target(start: Vec3, target: Vec3, position: Vec3) -> bool {
    let target = Vec3::sub(&target, &start);
    let traveled = Vec3::sub(&position, &start);
    let distance = length(&target);
    let stored_length = distance as f32;
    distance < f64::from(0.00005_f32) || {
        let projection = (f64::from(target.z) * f64::from(traveled.z)
            + f64::from(target.y) * f64::from(traveled.y)
            + f64::from(target.x) * f64::from(traveled.x))
            / f64::from(stored_length);
        projection >= 0. && projection - f64::from(stored_length) > f64::from(-0.1_f32)
    }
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
            #[cfg(test)]
            active: true,
        }
    }

    #[cfg(test)]
    pub fn active(&self) -> bool {
        self.active
    }

    #[cfg(test)]
    pub fn advance(&mut self, position: Vec3, delta_sec: f32) -> Option<Vec3> {
        if !self.active {
            return None;
        }
        if self.reached(position) {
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

    #[cfg(test)]
    fn reached(&self, position: Vec3) -> bool {
        reached_target(self.start, self.target, position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(value: &serde_json::Value) -> Vec3 {
        Vec3::new(
            f32::from_bits(value[0].as_u64().unwrap() as u32),
            f32::from_bits(value[1].as_u64().unwrap() as u32),
            f32::from_bits(value[2].as_u64().unwrap() as u32),
        )
    }

    fn point(value: &serde_json::Value) -> Vec3 {
        Vec3::new(
            value[0].as_f64().unwrap() as f32,
            value[1].as_f64().unwrap() as f32,
            value[2].as_f64().unwrap() as f32,
        )
    }

    #[test]
    fn scene_route_release_drops_follow_path_without_retiring_straight_or_back_step() {
        let position = Vec3::new(18., 0., 18.);
        let target = Vec3::new(78., 0., 78.);
        for mode in [2, 4, 8] {
            let mut motion = ScriptStraightMotion::new(velocity(Vec3::new(1., 0., 2.)));
            match mode {
                2 => {
                    motion.request_route(ScriptRoute::new(&[position, target]).unwrap(), 80., 800.)
                }
                4 => motion.request(position, target, 80., 800.).unwrap(),
                _ => motion.request_back_step(position, Vec3::new(0., 0., 1.), 75.),
            }
            motion.follow.target = target;
            motion.follow.tracking = true;
            let retained = |motion: &ScriptStraightMotion| {
                format!(
                    "{:?}",
                    (
                        motion.work,
                        motion.back_step,
                        motion.follow.target,
                        motion.velocity,
                        motion.speed,
                        motion.force,
                    )
                )
            };
            let before = retained(&motion);
            motion.release_scene_route();
            assert!(motion.route.is_none());
            assert!(!motion.follow.tracking);
            assert_eq!(motion.active(), mode != 2);
            assert_eq!(retained(&motion), before);
        }
    }

    #[test]
    fn follow_rejects_unverified_layers_and_geometry_without_replacing_work() {
        let position = Vec3::new(18., 0., 18.);
        let target = Vec3::new(78., 0., 78.);
        let mut motion = ScriptStraightMotion::new(velocity(Vec3::new(1., 0., 2.)));
        motion.request_route(ScriptRoute::new(&[position, target]).unwrap(), 80., 800.);
        let planner = TestFollowPlanner {
            terrain: "clear".into(),
            clearance: 2,
            events: Default::default(),
        };
        let before = format!("{motion:?}");
        for (target, layer) in [
            (target, 1),
            (Vec3::new(f32::NAN, 0., 78.), 0),
            (position, 0),
        ] {
            assert!(
                motion
                    .request_follow(position, target, 0, layer, false, [80., 800.], &planner)
                    .is_err()
            );
            assert_eq!(format!("{motion:?}"), before);
        }
        motion
            .request_follow(position, target, 0, 0, false, [80., 800.], &planner)
            .unwrap();
        planner.events.borrow_mut().clear();
        let mut pose = ScriptMotionPose {
            physical: position,
            ground: position,
            logical: position,
            previous: position,
        };
        motion.advance_with_follow_navigation(
            &mut pose,
            ScriptMotionMode::Npc,
            0.125,
            false,
            true,
            Vec3::new(0., 0., 1.),
            1,
            Some(&planner),
            |_| panic!("unverified layer must not move"),
            |_| 0.,
        );
        assert!(!motion.active());
        assert!(motion.follow.tracking);
        assert!(planner.events.borrow().is_empty());
    }

    #[test]
    fn retained_straight_and_back_step_follow_retire_before_cross_layer_movement() {
        let position = Vec3::new(18., 0., 18.);
        let target = Vec3::new(19., 999., 18.);
        let planner = TestFollowPlanner {
            terrain: "clear".into(),
            clearance: 2,
            events: Default::default(),
        };
        for back_step in [false, true] {
            for bound in [false, true] {
                let mut motion = ScriptStraightMotion::new(velocity(Vec3::new(1., 0., 2.)));
                if back_step {
                    motion.request_back_step(position, Vec3::new(1., 0., 0.), 60.);
                } else {
                    motion
                        .request(position, Vec3::new(78., 0., 18.), 80., 800.)
                        .unwrap();
                }
                motion
                    .request_follow(position, target, 0, 0, false, [80., 800.], &planner)
                    .unwrap();
                assert!(motion.active());
                planner.events.borrow_mut().clear();
                let mut pose = ScriptMotionPose {
                    physical: position,
                    ground: position,
                    logical: position,
                    previous: position,
                };
                motion.advance_with_follow_navigation(
                    &mut pose,
                    ScriptMotionMode::Npc,
                    0.125,
                    false,
                    true,
                    Vec3::new(0., 0., 1.),
                    1,
                    bound.then_some(&planner as &dyn ScriptFollowPlanner),
                    |_| panic!("unverified layer must not move"),
                    |_| panic!("unverified layer must not sample"),
                );
                assert!(!motion.active());
                assert!(motion.follow.tracking);
                assert_eq!(bits(motion.follow.target), bits(target));
                assert_eq!(bits(pose.physical), bits(position));
                assert!(planner.events.borrow().is_empty());
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_MONSTER_PATH_OWNER_ORACLE from original follow requests"]
    fn follow_requests_install_native_routes_and_preserve_retained_owner_state() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MONSTER_PATH_OWNER_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let profiles: Vec<_> = (1..=2)
            .map(|mode| {
                let case = native["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|c| {
                        c["request"] == "follow"
                            && c["old_work"] == 0
                            && c["terrain"] == "clear"
                            && c["mode"] == mode
                    })
                    .unwrap();
                ["speed", "force"]
                    .map(|key| f32::from_bits(case["after"][key].as_u64().unwrap() as u32))
            })
            .collect();
        for case in native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["request"] == "follow")
        {
            let before = &case["before"];
            let position = raw(&before["position"]);
            let mut motion = ScriptStraightMotion::new(velocity(Vec3::new_zeros()));
            let settings =
                ["speed", "force"].map(|key| f32::from_bits(before[key].as_u64().unwrap() as u32));
            match case["old_work"].as_u64().unwrap() {
                2 => {
                    let planner = TestFollowPlanner {
                        terrain: "clear".into(),
                        clearance: 2,
                        events: Default::default(),
                    };
                    let ScriptFollowPath::Route(route) = planner
                        .rebuild(position, Vec3::new(78., 0., 78.), 0)
                        .unwrap()
                    else {
                        panic!("fixture route");
                    };
                    motion.request_route(route, settings[0], settings[1]);
                }
                4 => {
                    motion
                        .request(position, raw(&before["target"]), settings[0], settings[1])
                        .unwrap();
                }
                8 => {
                    motion.request_back_step(position, Vec3::new(-0., -0., -1.), 75.);
                }
                0 => {}
                _ => panic!("unverified fixture"),
            }
            motion.velocity.current = raw(&before["velocity"]);
            motion.velocity.desired = raw(&before["saved_velocity"]);
            motion.follow.retries = case["counter"].as_i64().unwrap() as i32;
            let planner = TestFollowPlanner {
                terrain: case["terrain"].as_str().unwrap().into(),
                clearance: 2,
                events: Default::default(),
            };
            motion
                .request_follow(
                    position,
                    point(&case["target"]),
                    0,
                    0,
                    case["forced"] == true,
                    profiles[case["mode"].as_u64().unwrap() as usize - 1],
                    &planner,
                )
                .unwrap();
            let after = &case["after"];
            let work = if motion.route.is_some() {
                2
            } else if motion.work.is_some() {
                4
            } else if motion.back_step.is_some() {
                8
            } else {
                0
            };
            assert_eq!(work, after["work"].as_u64().unwrap(), "{case}");
            assert_eq!(
                serde_json::json!(*planner.events.borrow()),
                case["request_events"],
                "{case}"
            );
            assert_eq!(
                bits(motion.follow.target),
                bits(raw(&after["target"])),
                "{case}"
            );
            assert!(motion.follow.tracking);
            assert_eq!(i64::from(motion.follow.retries), case["retry"], "{case}");
            assert_eq!(
                motion.speed.to_bits(),
                after["speed"].as_u64().unwrap() as u32,
                "{case}"
            );
            assert_eq!(
                motion.force.to_bits(),
                after["force"].as_u64().unwrap() as u32,
                "{case}"
            );
            assert_eq!(
                bits(motion.velocity.current),
                bits(raw(&after["velocity"])),
                "{case}"
            );
            assert_eq!(
                bits(motion.velocity.desired),
                bits(raw(&after["saved_velocity"])),
                "{case}"
            );
            if let Some(route) = &motion.route {
                let expected = ScriptRoute::new(
                    &case["path"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(raw)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
                assert_eq!(format!("{route:?}"), format!("{expected:?}"), "{case}");
            }
            motion.retire();
            assert!(motion.follow.tracking);
            motion.stop();
            assert!(!motion.follow.tracking);
        }
    }

    #[test]
    #[ignore = "requires PAL3_TRACKED_ROUTE_ORACLE from original refresh frames"]
    fn owned_follow_refresh_precedes_native_velocity_and_candidate_integration() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_TRACKED_ROUTE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["frames"].as_array().unwrap() {
            let position = point(&case["position"]);
            let target = point(&case["target"]);
            let mut motion = ScriptStraightMotion::new(ScriptVelocity {
                current: raw(&case["before"]["velocity"]),
                desired: raw(&case["before"]["saved_velocity"]),
                acceleration: raw(&case["before"]["acceleration"]),
            });
            motion.request_route(
                ScriptRoute::new(
                    &case["path"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(point)
                        .collect::<Vec<_>>(),
                )
                .unwrap(),
                80.,
                800.,
            );
            motion.follow = ScriptFollowState {
                target,
                layer: 0,
                tracking: true,
                retries: 30,
            };
            let planner = TestFollowPlanner {
                terrain: case["terrain"].as_str().unwrap().into(),
                clearance: 3,
                events: Default::default(),
            };
            let mut pose = ScriptMotionPose {
                physical: position,
                ground: position,
                logical: position,
                previous: position,
            };
            let mut candidates = Vec::new();
            motion.advance_with_follow_navigation(
                &mut pose,
                if case["primary"] == 2 {
                    ScriptMotionMode::Party
                } else {
                    ScriptMotionMode::Npc
                },
                case["delta"].as_f64().unwrap() as f32,
                false,
                true,
                point(&case["forward"]),
                0,
                Some(&planner),
                |candidate| {
                    candidates.push(bits(candidate));
                    planner.events.borrow_mut().push("integration");
                    false
                },
                |_| 0.,
            );
            for (actual, key) in [
                (motion.velocity.current, "velocity"),
                (motion.velocity.desired, "saved_velocity"),
                (motion.velocity.acceleration, "acceleration"),
            ] {
                assert_eq!(
                    bits(actual),
                    bits(raw(&case["after"][key])),
                    "{key}: {case}"
                );
            }
            assert_eq!(serde_json::json!(candidates), case["candidates"], "{case}");
            let expected: Vec<_> = case["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|e| {
                    let kind = e["kind"].as_str().unwrap();
                    ["visibility", "plan", "integration"]
                        .contains(&kind)
                        .then_some(kind)
                })
                .collect();
            assert_eq!(*planner.events.borrow(), expected, "{case}");
            assert_eq!(motion.active(), case["after"]["work"] == 2, "{case}");
            assert_eq!(
                i64::from(motion.follow.retries),
                case["after"]["retry"],
                "{case}"
            );
            assert!(motion.follow.tracking);
            assert_eq!(
                motion.speed.to_bits(),
                case["after"]["speed"].as_u64().unwrap() as u32,
                "{case}"
            );
        }
    }

    #[test]
    fn shared_endpoint_height_changes_straight_steering_and_both_work_arrivals() {
        for back_step in [false, true] {
            let position = Vec3::new(18., 0., 18.);
            let mut motion = ScriptStraightMotion::new(velocity(Vec3::new_zeros()));
            motion
                .request(position, Vec3::new(78., 0., 78.), 80., 800.)
                .unwrap();
            if back_step {
                motion.request_back_step(position, Vec3::new(-0., -0., -1.), 75.);
            }
            motion.follow.target = Vec3::new(19., 30., 19.);
            motion.follow.tracking = true;
            let mut pose = ScriptMotionPose {
                physical: position,
                ground: position,
                logical: position,
                previous: position,
            };
            motion.advance(
                &mut pose,
                ScriptMotionMode::Party,
                0.125,
                false,
                |_| false,
                |_| 0.,
            );
            assert!(motion.active());
            if back_step {
                assert_eq!(motion.velocity.current.z, -70.);
            } else {
                assert!(motion.velocity.current.x > 2. && motion.velocity.current.x < 3.);
                assert!(motion.velocity.desired.y > 79.);
                assert_eq!(motion.velocity.current.y, 0.);
            }
            pose.physical = motion.follow.target;
            motion.advance(
                &mut pose,
                ScriptMotionMode::Party,
                0.125,
                false,
                |_| false,
                |_| 0.,
            );
            assert!(!motion.active());
            assert_eq!(motion.follow.target.y, 30.);
            assert!(motion.follow.tracking);
            assert_eq!(
                (motion.speed, motion.force),
                if back_step { (80., 800.) } else { (0., 0.) }
            );
            assert_eq!(bits(motion.velocity.current), [0; 3]);
            motion.stop_at(&mut pose);
            assert!(!motion.follow.tracking);
            assert_eq!(motion.follow.target.y, 30.);
        }
    }

    #[test]
    #[ignore = "requires PAL3_FOLLOW_SHARED_TARGET_ORACLE from original near-follow frames"]
    fn retained_work_reads_shared_target_for_steering_arrival_and_final_snap() {
        use serde_json::Value;
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_FOLLOW_SHARED_TARGET_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let words = |value: &Value| {
            Vec3::new(
                f32::from_bits(value[0].as_u64().unwrap() as u32),
                f32::from_bits(value[1].as_u64().unwrap() as u32),
                f32::from_bits(value[2].as_u64().unwrap() as u32),
            )
        };
        for case in native["cases"].as_array().unwrap() {
            let before = &case["before"];
            let start = words(&before["position"]);
            let mut motion = ScriptStraightMotion::new(ScriptVelocity {
                current: Vec3::new_zeros(),
                desired: Vec3::new_zeros(),
                acceleration: Vec3::new_zeros(),
            });
            motion
                .request(start, Vec3::new(78., 0., 78.), 80., 800.)
                .unwrap();
            if case["work"] == 8 {
                let old_target = words(&before["target"]);
                motion.request_back_step(start, Vec3::new(-0., -0., -1.), start.z - old_target.z);
            }
            motion.velocity.current = words(&before["velocity"]);
            motion.velocity.desired = words(&before["saved_velocity"]);
            let planner = TestFollowPlanner {
                terrain: "clear".into(),
                clearance: 2,
                events: Default::default(),
            };
            motion
                .request_follow(
                    start,
                    words(&case["requested"]["target"]),
                    0,
                    0,
                    false,
                    [80., 800.],
                    &planner,
                )
                .unwrap();
            assert_eq!(*planner.events.borrow(), ["plan"]);
            let position = words(&case["frame_before"]["position"]);
            let mut pose = ScriptMotionPose {
                physical: position,
                ground: Vec3::new_zeros(),
                logical: position,
                previous: position,
            };
            let mut candidates = Vec::new();
            motion.advance(
                &mut pose,
                if case["primary"] == 2 {
                    ScriptMotionMode::Party
                } else {
                    ScriptMotionMode::Npc
                },
                case["delta"].as_f64().unwrap() as f32,
                false,
                |candidate| {
                    candidates.push(bits(candidate));
                    false
                },
                |_| 0.,
            );
            let after = &case["after"];
            for (actual, field) in [
                (motion.follow.target, "target"),
                (motion.velocity.current, "velocity"),
                (motion.velocity.desired, "saved_velocity"),
                (motion.velocity.acceleration, "acceleration"),
            ] {
                assert_eq!(bits(actual), bits(words(&after[field])), "{field}: {case}");
            }
            let expected: Vec<_> = case["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| bits(words(value)))
                .collect();
            assert_eq!(candidates, expected, "{case}");
            assert_eq!(
                motion.active(),
                after["work"].as_u64().unwrap() != 0,
                "{case}"
            );
            assert_eq!(
                motion.speed.to_bits(),
                after["speed"].as_u64().unwrap() as u32
            );
            assert_eq!(
                motion.force.to_bits(),
                after["force"].as_u64().unwrap() as u32
            );
            assert_eq!(motion.follow.tracking, after["tracking"] == 1);
            motion.stop();
            assert!(!motion.follow.tracking);
            assert_eq!(bits(motion.follow.target), bits(words(&after["target"])));
        }
    }

    #[test]
    fn route_work_replacement_retains_velocity_and_same_grid_but_stop_and_near_clear_work() {
        let mut motion = ScriptStraightMotion::new(ScriptVelocity {
            current: Vec3::new(0., 0., -70.),
            desired: Vec3::new(0., 0., -70.),
            acceleration: Vec3::new(10., 0., 20.),
        });
        let position = Vec3::new_zeros();
        let route = || ScriptRoute::new(&[position, Vec3::new(0., 0., 75.)]).unwrap();
        motion.request_route(route(), 80., 800.);
        motion
            .request_grid(position, position, (0, 0), 200., 1200.)
            .unwrap();
        assert!(motion.route.is_some());
        assert_eq!(motion.velocity.current.z, -70.);
        assert_eq!((motion.speed, motion.force), (80., 800.));
        motion
            .request(position, Vec3::new(0., 0., 1.), 200., 1200.)
            .unwrap();
        assert!(!motion.active());
        assert_eq!(motion.velocity.current.z, -70.);
        motion.request_route(route(), 80., 800.);
        motion.request_back_step(position, Vec3::BACK, 75.);
        assert!(motion.back_step.is_some() && motion.route.is_none());
        motion.request_route(route(), 80., 800.);
        assert!(motion.route.is_some() && motion.back_step.is_none());
        motion.stop();
        assert!(!motion.active());
        assert_eq!(motion.velocity.current.z, 0.);
        assert_eq!(motion.velocity.acceleration.z, 20.);
    }

    #[test]
    #[ignore = "requires PAL3_ROUTE_GROUND_OWNER_ORACLE from original work2 actor frames"]
    fn route_motion_matches_original_ground_pose_velocity_and_retirement_frames() {
        use crate::openpal3::loaders::nav_loader::{NavFile, NavMap, NavMapPoint};
        use crate::openpal3::scene::scene::Nav;
        use serde_json::Value;
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ROUTE_GROUND_OWNER_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let point = |v: &Value| {
            Vec3::new(
                v[0].as_f64().unwrap() as f32,
                v[1].as_f64().unwrap() as f32,
                v[2].as_f64().unwrap() as f32,
            )
        };
        for (index, case) in native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .chain(native["snaps"].as_array().unwrap())
            .enumerate()
        {
            let state = &case["requested"]["state"];
            let mut pose = ScriptMotionPose {
                physical: point(&state["position"]),
                ground: point(&state["ground"]),
                logical: point(&state["logical"]),
                previous: point(&state["previous"]),
            };
            let mut motion = ScriptStraightMotion::new(ScriptVelocity {
                current: point(&state["velocity"]),
                desired: point(&state["desired"]),
                acceleration: point(&state["acceleration"]),
            });
            let points: Vec<_> = case["route"]
                .as_array()
                .unwrap()
                .iter()
                .map(point)
                .collect();
            motion.request_route(
                ScriptRoute::new(&points).unwrap(),
                state["speed"].as_f64().unwrap() as f32,
                state["force"].as_f64().unwrap() as f32,
            );
            let step = case["step"].as_f64().unwrap() as f32;
            let nav = Nav::new(
                NavFile {
                    version: 2,
                    maps: vec![NavMap {
                        layer_triggers: None,
                        min_coord: Vec3::new(-192., 0., -192.),
                        max_coord: Vec3::new(579.25, 0., 583.75),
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
            for (frame_index, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
                let mut candidates = vec![];
                motion.advance_with_forward_height_guard(
                    &mut pose,
                    if case["primary"] == 2 {
                        ScriptMotionMode::Party
                    } else {
                        ScriptMotionMode::Npc
                    },
                    case["delta"].as_f64().unwrap() as f32,
                    false,
                    true,
                    point(&frame["forward"]),
                    |position| {
                        candidates.push(bits(position));
                        case["accept"] == true
                    },
                    |position| nav.role_ground_height(0, position),
                );
                let expected = &frame["after"]["state"];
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
                        bits(point(&expected[name])),
                        "{name}: route {index} frame {frame_index}"
                    );
                }
                assert_eq!(
                    motion.active(),
                    expected["movement"] == 2,
                    "work: route {index} frame {frame_index}"
                );
                assert_eq!(
                    motion.speed.to_bits(),
                    (expected["speed"].as_f64().unwrap() as f32).to_bits()
                );
                assert_eq!(
                    motion.force.to_bits(),
                    (expected["force"].as_f64().unwrap() as f32).to_bits()
                );
                let expected_candidates: Vec<_> = frame["candidates"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| bits(point(p)))
                    .collect();
                assert_eq!(
                    candidates, expected_candidates,
                    "candidates: route {index} frame {frame_index}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ROLE_LOCOMOTION_ANIMATION_ORACLE from original selector controls"]
    fn locomotion_animation_matches_original_model_prefix_kind_and_mode_selection() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ROLE_LOCOMOTION_ANIMATION_ORACLE").unwrap())
                .unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let (preferred, fallback, rate) = locomotion_animation(
                case["prefix"].as_str().unwrap(),
                case["kind"].as_u64().unwrap() as u8,
                case["mode"].as_i64().unwrap() as i32,
            );
            assert_eq!(preferred, case["preferred"].as_str(), "{case}");
            if case["prefix"].as_str().unwrap().starts_with('1') {
                assert_eq!(fallback, case["selected"].as_str().unwrap(), "{case}");
            } else {
                assert_eq!(fallback, case["fallback"].as_str().unwrap(), "{case}");
            }
            assert_eq!(
                u64::from(rate.to_bits()),
                case["rate"].as_u64().unwrap(),
                "{case}"
            );
        }
    }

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
            motion.follow.tracking = true;
            motion.follow.retries = 30;
            motion.follow.layer = 2;
            let target = motion.follow.target;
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
            assert!(motion.follow.tracking);
            assert_eq!(motion.follow.retries, 30);
            assert_eq!(motion.follow.layer, 2);
            assert_eq!(bits(motion.follow.target), bits(target));
            motion.stop();
            assert!(!motion.follow.tracking);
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
    fn backstep_replacement_keeps_selected_speed_and_retirement_frame_acceleration() {
        let mut motion = ScriptStraightMotion::new(velocity(Vec3::new_zeros()));
        let mut pose = ScriptMotionPose {
            physical: Vec3::new_zeros(),
            ground: Vec3::new_zeros(),
            logical: Vec3::new(0., 1., 0.),
            previous: Vec3::new_zeros(),
        };
        motion
            .request(pose.physical, Vec3::new(0., 0., 75.), 80., 800.)
            .unwrap();
        motion.advance(
            &mut pose,
            ScriptMotionMode::Npc,
            0.125,
            false,
            |_| true,
            |_| 0.,
        );
        motion.request_back_step(pose.physical, Vec3::new(-0., -0., -1.), 10.);
        motion.advance(
            &mut pose,
            ScriptMotionMode::Npc,
            0.5,
            false,
            |_| true,
            |_| 0.,
        );
        assert_eq!(pose.physical.z, -8.);
        assert!(motion.active());
        motion.advance(
            &mut pose,
            ScriptMotionMode::Npc,
            0.125,
            false,
            |_| true,
            |_| 0.,
        );
        assert!(!motion.active());
        assert_eq!(motion.velocity.current.z, 80.);
        assert_eq!(pose.physical.z, 2.);
        assert_eq!((motion.speed, motion.force), (80., 800.));
        assert_eq!(motion.velocity.acceleration.z, 80.);
    }

    #[test]
    fn backstep_same_cell_retains_work_and_near_straight_request_keeps_backward_drift() {
        let position = Vec3::new_zeros();
        let mut motion = ScriptStraightMotion::new(velocity(Vec3::new_zeros()));
        motion
            .request(position, Vec3::new(0., 0., 75.), 80., 800.)
            .unwrap();
        motion.request_back_step(position, Vec3::new(-0., -0., -1.), 10.);
        motion
            .request_grid(position, position, (0, 0), 200., 1200.)
            .unwrap();
        assert!(motion.back_step.is_some());
        motion
            .request(position, Vec3::new(0., 999., 1.), 200., 1200.)
            .unwrap();
        assert!(!motion.active());
        assert_eq!(motion.velocity.current.z, -70.);
        assert_eq!(motion.velocity.desired.z, -70.);
        assert_eq!((motion.speed, motion.force), (80., 800.));
        let mut pose = ScriptMotionPose {
            physical: position,
            ground: Vec3::new(0., 10., 0.),
            logical: Vec3::new(0., 11., 0.),
            previous: Vec3::new(999., 999., 999.),
        };
        motion.stop_at(&mut pose);
        assert_eq!(bits(pose.previous), bits(position));
        assert_eq!(pose.logical.y, 11.);
        assert_eq!(pose.ground.y, 10.);
        assert_eq!(motion.velocity.current.z, 0.);
        assert_eq!((motion.speed, motion.force), (0., 0.));
    }

    #[test]
    #[ignore = "requires PAL3_ROLE_MOTION_REPLACEMENT_ORACLE from original work replacement controls"]
    fn role_motion_replacement_matches_original_work_velocity_and_retirement_frames() {
        use serde_json::Value;
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ROLE_MOTION_REPLACEMENT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let point = |v: &Value| {
            Vec3::new(
                v[0].as_f64().unwrap() as f32,
                v[1].as_f64().unwrap() as f32,
                v[2].as_f64().unwrap() as f32,
            )
        };
        let check = |pose: &ScriptMotionPose, motion: &ScriptStraightMotion, expected: &Value| {
            let state = &expected["state"];
            for (actual, field) in [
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
                    bits(point(&state[field])),
                    "{field}: {expected}"
                );
            }
            let work = if motion.back_step.is_some() {
                8
            } else if motion.work.is_some() {
                4
            } else {
                0
            };
            assert_eq!(work, state["movement"].as_u64().unwrap(), "{expected}");
            assert_eq!(
                motion.speed,
                state["speed"].as_f64().unwrap() as f32,
                "{expected}"
            );
            assert_eq!(
                motion.force,
                state["force"].as_f64().unwrap() as f32,
                "{expected}"
            );
            assert_eq!(
                bits(pose.physical),
                bits(point(&expected["saved_position"]))
            );
        };
        for case in native["cases"].as_array().unwrap() {
            let state = &case["before"]["state"];
            let mut pose = ScriptMotionPose {
                physical: point(&state["position"]),
                ground: point(&state["ground"]),
                logical: point(&state["logical"]),
                previous: point(&state["previous"]),
            };
            let mut motion = ScriptStraightMotion::new(ScriptVelocity {
                current: point(&state["velocity"]),
                desired: point(&state["desired"]),
                acceleration: point(&state["acceleration"]),
            });
            let running = case["mode"] == 2;
            let party = case["primary"] == 2;
            let speed = if running {
                200.
            } else if party {
                100.
            } else {
                80.
            };
            let force = if running { 1200. } else { 800. };
            motion
                .request(pose.physical, Vec3::new(80., 0., 150.), speed, force)
                .unwrap();
            check(&pose, &motion, &case["requested"]);
            for frame in case["frames"].as_array().unwrap() {
                match frame["event"].as_str() {
                    Some("back") => {
                        motion.request_back_step(pose.physical, Vec3::new(-0., -0., -1.), 10.)
                    }
                    Some("near" | "far") => motion
                        .request(pose.physical, point(&frame["point"]), speed, force)
                        .unwrap(),
                    Some("same") => motion
                        .request_grid(
                            pose.physical,
                            Vec3::new(-192., 0., -192.),
                            (
                                frame["point"][0].as_i64().unwrap() as i32,
                                frame["point"][1].as_i64().unwrap() as i32,
                            ),
                            speed,
                            force,
                        )
                        .unwrap(),
                    Some("stop") => motion.stop_at(&mut pose),
                    None => {}
                    _ => panic!("Unexpected replacement event: {frame}"),
                }
                check(&pose, &motion, &frame["issued"]);
                let mut candidates = vec![];
                motion.advance(
                    &mut pose,
                    if party {
                        ScriptMotionMode::Party
                    } else {
                        ScriptMotionMode::Npc
                    },
                    case["delta"].as_f64().unwrap() as f32,
                    false,
                    |candidate| {
                        candidates.push(bits(candidate));
                        case["accept"] == true
                    },
                    |_| 10.,
                );
                check(&pose, &motion, &frame["after"]);
                let expected: Vec<_> = frame["candidates"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| bits(point(v)))
                    .collect();
                assert_eq!(candidates, expected, "{frame}");
            }
        }
    }

    #[test]
    fn straight_grid_same_cell_preserves_work_but_near_neighbor_clears_only_work() {
        let position = Vec3::new(0., 0., 0.);
        let mut motion = ScriptStraightMotion::new(velocity(Vec3::new(0., 0., -70.)));
        motion
            .request(position, Vec3::new(0., 0., 75.), 80., 800.)
            .unwrap();
        motion
            .request_grid(position, Vec3::new_zeros(), (0, 0), 200., 1200.)
            .unwrap();
        assert!(motion.active());
        assert_eq!(motion.follow.target.z, 75.);
        assert_eq!((motion.speed, motion.force), (80., 800.));
        // Adjacent cell center is still within the direct-request twelve-unit threshold.
        motion
            .request_grid(position, Vec3::new_zeros(), (-1, 0), 200., 1200.)
            .unwrap();
        assert!(!motion.active());
        assert_eq!(motion.velocity.current.z, -70.);
        assert_eq!((motion.speed, motion.force), (80., 800.));
    }

    #[test]
    fn straight_grid_preserves_boundary_precision_and_does_not_clamp_target_cells() {
        let origin = Vec3::new(-12., 0., -12.);
        let position = Vec3::new(-1.2e-9, 99., 0.);
        assert!(
            ScriptStraight::grid_target(position, origin, (0, 1))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            bits(
                ScriptStraight::grid_target(position, origin, (1, 1))
                    .unwrap()
                    .unwrap()
            ),
            bits(Vec3::new(6., 0., 6.))
        );
        let outside = ScriptStraight::grid_target(position, origin, (-100, 100))
            .unwrap()
            .unwrap();
        assert_eq!(bits(outside), bits(Vec3::new(-1206., 0., 1194.)));
        let mut motion = ScriptStraightMotion::new(velocity(Vec3::new_zeros()));
        motion
            .request(Vec3::new_zeros(), Vec3::new(0., 0., 75.), 80., 800.)
            .unwrap();
        assert!(
            motion
                .request_grid(Vec3::new(f32::NAN, 0., 0.), origin, (0, 0), 200., 1200.)
                .is_err()
        );
        assert!(motion.active());
        assert_eq!(motion.follow.target.z, 75.);
    }

    #[test]
    fn role_placement_preserves_physical_height_and_bypasses_movement_height_guard() {
        for locked in [false, true] {
            let mut pose = ScriptMotionPose {
                physical: Vec3::new(10., 30., 30.),
                ground: Vec3::new(10., 10., 30.),
                logical: Vec3::new(10., -45.5, 30.),
                previous: Vec3::new_zeros(),
            };
            let target = Vec3::new(80., 999., 150.);
            pose.place(target, locked, |_| {
                assert!(!locked);
                110.
            });
            assert_eq!(bits(pose.physical), bits(Vec3::new(80., 30., 150.)));
            assert_eq!(bits(pose.previous), bits(pose.physical));
            assert_eq!(
                bits(pose.logical),
                bits(if locked {
                    target
                } else {
                    Vec3::new(80., 111., 150.)
                })
            );
            assert_eq!(
                bits(pose.ground),
                bits(if locked {
                    Vec3::new(10., 10., 30.)
                } else {
                    Vec3::new(80., 110., 150.)
                })
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_ROLE_PLACEMENT_GROUND_ORACLE from local original placement controls"]
    fn role_placement_matches_original_physical_logical_and_capture_mapping() {
        use crate::openpal3::loaders::nav_loader::{NavFile, NavMap, NavMapPoint};
        use crate::openpal3::scene::scene::Nav;
        use serde_json::Value;
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ROLE_PLACEMENT_GROUND_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let point = |v: &Value| {
            Vec3::new(
                v[0].as_f64().unwrap() as f32,
                v[1].as_f64().unwrap() as f32,
                v[2].as_f64().unwrap() as f32,
            )
        };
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
                                    height: if z >= 22 { 110. } else { 10. },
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
        for case in native["cases"].as_array().unwrap() {
            let before = &case["before"]["state"];
            let after = &case["after"]["state"];
            let mut pose = ScriptMotionPose {
                physical: point(&before["position"]),
                ground: point(&before["ground"]),
                logical: point(&before["logical"]),
                previous: point(&before["previous"]),
            };
            let mut samples = 0;
            pose.place(point(&case["point"]), case["locked"] == true, |position| {
                samples += 1;
                nav.role_ground_height(0, position)
            });
            assert_eq!(samples, usize::from(case["locked"] == false));
            for (actual, name) in [
                (pose.physical, "position"),
                (pose.ground, "ground"),
                (pose.logical, "logical"),
                (pose.previous, "previous"),
            ] {
                assert_eq!(bits(actual), bits(point(&after[name])), "{name}: {case}");
            }
            let captured = if after["movement"] == 3 {
                pose.logical
            } else {
                pose.physical
            };
            assert_eq!(
                bits(captured),
                bits(point(&case["after"]["saved_position"])),
                "{case}"
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_STRAIGHT_GRID_ORACLE from local original grid requests"]
    fn straight_grid_matches_original_requests_with_native_cell_initialization() {
        use serde_json::Value;
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_STRAIGHT_GRID_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let point = |v: &Value| {
            Vec3::new(
                v[0].as_f64().unwrap() as f32,
                v[1].as_f64().unwrap() as f32,
                v[2].as_f64().unwrap() as f32,
            )
        };
        let words = |v: &Value| {
            Vec3::new(
                f32::from_bits(v[0].as_u64().unwrap() as u32),
                f32::from_bits(v[1].as_u64().unwrap() as u32),
                f32::from_bits(v[2].as_u64().unwrap() as u32),
            )
        };
        for case in native["cases"].as_array().unwrap() {
            let position = point(&case["position"]);
            let target = ScriptStraight::grid_target(
                position,
                point(&case["origin"]),
                (
                    case["target"][0].as_i64().unwrap() as i32,
                    case["target"][1].as_i64().unwrap() as i32,
                ),
            )
            .unwrap();
            if let Some(target) = target {
                let work = ScriptStraight::request(position, target).unwrap();
                assert_eq!(work.is_some(), case["after"]["work"] == 4, "{case}");
                if let Some(work) = work {
                    assert_eq!(bits(work.target()), bits(words(&case["after"]["target"])));
                } else {
                    assert_eq!(case["after"]["work"], 0, "{case}");
                    assert_eq!(
                        case["before"]["velocity"], case["after"]["velocity"],
                        "{case}"
                    );
                    assert_eq!(case["before"]["speed"], case["after"]["speed"], "{case}");
                    assert_eq!(case["before"]["force"], case["after"]["force"], "{case}");
                }
            } else {
                assert_eq!(case["same"], true, "{case}");
                assert_eq!(case["before"], case["after"], "{case}");
            }
        }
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
