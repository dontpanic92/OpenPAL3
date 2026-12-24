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
        (squared > f64::from(0.005_f32))
            .then(|| integrate_capped_step(position, self.current, delta_sec))
    }
}

pub(super) fn integrate_capped_step(position: Vec3, velocity: Vec3, delta_sec: f32) -> Vec3 {
    let mut step = Vec3::scalar_mul(delta_sec, &velocity);
    let magnitude = length(&step);
    if magnitude > 18. {
        step = scaled(&step, 18. / magnitude);
    }
    Vec3::add(&position, &step)
}

/// PAL3 414350 / PAL3A 412150: four ordered probes, then one full-length retry.
pub(super) fn player_wall_slide(
    position: Vec3,
    target: Vec3,
    facing: Vec3,
    previous: &mut Vec3,
    mut walkable: impl FnMut(Vec3) -> bool,
) -> Option<Vec3> {
    let position = Vec3::new(position.x, 0., position.z);
    let right = Vec3::new(facing.z, 0., -facing.x);
    let mut admitted = false;
    let mut slide = Vec3::new_zeros();
    for (side, forward) in [(6., 6.), (-6., 6.), (12., 0.), (-12., 0.)] {
        let offset = Vec3::new(
            side * right.x + forward * facing.x,
            0.,
            (f64::from(side) * f64::from(right.z) + f64::from(forward) * f64::from(facing.z))
                as f32,
        );
        slide = Vec3::add(&position, &offset);
        if walkable(slide) {
            admitted = true;
            slide = Vec3::sub(&slide, &position);
        }
    }
    if !admitted {
        return None;
    }
    // Admission is sticky, but a blocked final probe leaves its world point in the vector.
    let magnitude = length(&slide);
    slide = if magnitude >= f64::from(0.005_f32) {
        scaled(&slide, 1. / magnitude)
    } else {
        Vec3::UP
    };
    let dot =
        f64::from(slide.x) * f64::from(previous.x) + f64::from(slide.z) * f64::from(previous.z);
    if dot < f64::from(-0.1_f32) {
        slide = *previous;
    }
    *previous = slide;
    let distance = length(&Vec3::new(target.x - position.x, 0., target.z - position.z)) as f32;
    let retry = Vec3::add(&position, &Vec3::scalar_mul(distance, &slide));
    walkable(retry).then_some(retry)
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

    pub(super) fn final_target(&self) -> Option<Vec3> {
        self.route
            .as_ref()
            .and_then(|route| route.points().last().copied())
            .or_else(|| {
                (self.work.is_some() || self.back_step.is_some()).then_some(self.follow.target)
            })
    }

    pub(super) fn final_direction(&self) -> Option<Vec3> {
        if let Some(route) = self.route.as_ref() {
            return route
                .points()
                .windows(2)
                .last()
                .map(|segment| Vec3::sub(&segment[1], &segment[0]));
        }
        self.work
            .map(|start| Vec3::sub(&self.follow.target, &start))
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
#[path = "script_movement_tests.rs"]
mod tests;
