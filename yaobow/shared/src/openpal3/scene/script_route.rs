use anyhow::{Context, Result, ensure};
use radiance::math::Vec3;

#[derive(Debug)]
struct Segment {
    length: f32,
    direction: Vec3,
}

#[derive(Debug)]
pub struct ScriptRoute {
    points: Vec<Vec3>,
    segments: Vec<Segment>,
    total: f32,
    pal3a_patrol: bool,
}

#[derive(Debug)]
pub struct ScriptRouteProjection {
    pub point: Vec3,
    pub direction: Vec3,
    pub along: f32,
    pub distance: f64,
}

#[derive(Debug)]
pub enum ScriptRouteSteering {
    Velocity(Vec3),
    Finished(Option<Vec3>),
}

#[derive(Debug)]
pub enum ScriptFollowSteering {
    Movement(ScriptRouteSteering),
    Refresh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptFollowPlan {
    Direct,
    Retain,
    Rebuild,
}

/// Retained 412e60 request metadata, separate from route planning and frame integration.
#[derive(Debug, Clone, Copy)]
pub struct ScriptFollowState {
    pub target: Vec3,
    pub layer: u32,
    pub tracking: bool,
    pub retries: i32,
}

impl Default for ScriptFollowState {
    fn default() -> Self {
        Self {
            target: Vec3::new_zeros(),
            layer: 0,
            tracking: false,
            retries: 0,
        }
    }
}

impl ScriptFollowState {
    pub fn request(
        &mut self,
        target: Vec3,
        layer: u32,
        route_active: bool,
        same_layer: bool,
        forced: bool,
        visible: impl FnOnce() -> bool,
    ) -> ScriptFollowPlan {
        self.target = target;
        self.layer = layer;
        self.tracking = true;
        if !route_active {
            self.retries = 0;
            return ScriptFollowPlan::Rebuild;
        }
        if same_layer && visible() {
            return ScriptFollowPlan::Direct;
        }
        if !forced {
            self.retries = self.retries.wrapping_add(1);
            if self.retries <= 30 {
                return ScriptFollowPlan::Retain;
            }
        }
        self.retries = 0;
        ScriptFollowPlan::Rebuild
    }

    /// Native 4181e0 clears tracking; generic 4142e0 retirement leaves this state intact.
    pub fn stop(&mut self) {
        self.tracking = false;
    }
}

fn finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

fn length(v: Vec3) -> f64 {
    (f64::from(v.x).powi(2) + f64::from(v.y).powi(2) + f64::from(v.z).powi(2)).sqrt()
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    f64::from(a.z) * f64::from(b.z)
        + f64::from(a.y) * f64::from(b.y)
        + f64::from(a.x) * f64::from(b.x)
}

pub(super) fn native_normalized(v: Vec3) -> Vec3 {
    let magnitude = length(v);
    if magnitude < f64::from(0.005_f32) {
        Vec3::UP
    } else {
        Vec3::new(
            (f64::from(v.x) / magnitude) as f32,
            (f64::from(v.y) / magnitude) as f32,
            (f64::from(v.z) / magnitude) as f32,
        )
    }
}

fn passed_route_end(start: Vec3, end: Vec3, position: Vec3) -> bool {
    let segment = Vec3::sub(&end, &start);
    let unspilled_length = length(segment);
    let stored_length = f64::from(unspilled_length as f32);
    unspilled_length < f64::from(0.00005_f32) || {
        let projection = dot(segment, Vec3::sub(&position, &start)) / stored_length;
        projection >= 0. && projection - stored_length > f64::from(-0.1_f32)
    }
}

impl ScriptRoute {
    pub fn points(&self) -> &[Vec3] {
        &self.points
    }

    pub fn new(points: &[Vec3]) -> Result<Self> {
        Self::build(points, false, false)
    }

    pub(super) fn new_patrol(mut points: Vec<Vec3>, pal3a: bool) -> Result<Self> {
        for point in &mut points {
            point.y = 0.;
        }
        Self::build(&points, true, pal3a)
    }

    fn build(points: &[Vec3], patrol: bool, pal3a_patrol: bool) -> Result<Self> {
        ensure!(
            (2..=256).contains(&points.len()) && points.iter().copied().all(finite),
            "PAL3 routes require 2..256 finite points"
        );
        let mut segments = Vec::with_capacity(points.len() - 1);
        let mut total = 0_f32;
        for pair in points.windows(2) {
            let delta = Vec3::sub(&pair[1], &pair[0]);
            let distance = length(delta);
            let stored_length = distance as f32;
            ensure!(
                finite(delta) && stored_length.is_finite() && (patrol || stored_length > 0.),
                "Unsupported degenerate PAL3 route segment"
            );
            // Retail projects a zero-length segment onto its start with no usable tangent.
            let scale = if distance == 0. { 0. } else { 1. / distance };
            segments.push(Segment {
                length: stored_length,
                direction: Vec3::new(
                    (f64::from(delta.x) * scale) as f32,
                    (f64::from(delta.y) * scale) as f32,
                    (f64::from(delta.z) * scale) as f32,
                ),
            });
            total += stored_length;
        }
        ensure!(total.is_finite(), "PAL3 route length overflow");
        Ok(Self {
            points: points.to_vec(),
            segments,
            total,
            pal3a_patrol,
        })
    }

    pub fn project(&self, position: Vec3) -> Option<ScriptRouteProjection> {
        if !finite(position) {
            return None;
        }
        let mut closest = None;
        let mut minimum = f32::from_bits(0x7f7ffffd);
        let mut traveled = 0.;
        for (pair, segment) in self.points.windows(2).zip(&self.segments) {
            let projection = if self.pal3a_patrol {
                dot(segment.direction, Vec3::sub(&position, &pair[0]))
            } else {
                // PAL3 408190 does not spill the differences before the dot product.
                (f64::from(position.z) - f64::from(pair[0].z)) * f64::from(segment.direction.z)
                    + (f64::from(position.y) - f64::from(pair[0].y))
                        * f64::from(segment.direction.y)
                    + (f64::from(position.x) - f64::from(pair[0].x))
                        * f64::from(segment.direction.x)
            };
            let (point, along) = if projection < 0. {
                (pair[0], 0.)
            } else if projection > f64::from(segment.length) {
                (pair[1], segment.length)
            } else {
                let offset = Vec3::new(
                    (projection * f64::from(segment.direction.x)) as f32,
                    (projection * f64::from(segment.direction.y)) as f32,
                    (projection * f64::from(segment.direction.z)) as f32,
                );
                (Vec3::add(&pair[0], &offset), projection as f32)
            };
            let distance = length(Vec3::sub(&position, &point));
            if distance < f64::from(minimum) {
                minimum = distance as f32;
                closest = Some(ScriptRouteProjection {
                    point,
                    direction: segment.direction,
                    along: traveled + along,
                    distance,
                });
            }
            traveled += segment.length;
        }
        closest
    }

    /// Native 4080f0 extrapolates negative distances and leaves excess distances unwritten.
    pub fn point_at(&self, distance: f32) -> Option<Vec3> {
        if !distance.is_finite() {
            return None;
        }
        let mut remaining = f64::from(distance);
        for (pair, segment) in self.points.windows(2).zip(&self.segments) {
            if f64::from(segment.length) < remaining {
                remaining -= f64::from(segment.length);
                continue;
            }
            if segment.length == 0. {
                return Some(pair[0]);
            }
            let fraction = remaining / f64::from(segment.length);
            let fraction = if self.pal3a_patrol {
                f64::from(fraction as f32)
            } else {
                fraction
            };
            let component =
                |a: f32, b: f32| ((f64::from(b) - f64::from(a)) * fraction + f64::from(a)) as f32;
            return Some(Vec3::new(
                component(pair[0].x, pair[1].x),
                component(pair[0].y, pair[1].y),
                component(pair[0].z, pair[1].z),
            ));
        }
        None
    }

    /// PAL3 413420 / PAL3A 4117d2: authored work9 follows one polyline in
    /// both directions. Unlike ordinary work2, arrival does not snap.
    pub(super) fn patrol_velocity(
        &self,
        position: Vec3,
        forward: Vec3,
        speed: f32,
        backward: bool,
    ) -> Result<Option<Vec3>> {
        let direction = if backward { -1. } else { 1. };
        let ahead = self
            .project(look_ahead(position, forward))
            .context("PAL3 patrol prediction has no finite projection")?;
        if ahead.distance < 6. && dot(ahead.direction, forward) * direction > 0.5 {
            return Ok(Some(Vec3::scalar_mul(speed, &forward)));
        }
        let current = self
            .project(position)
            .context("PAL3 patrol position has no finite projection")?;
        let distance = f64::from(current.along) + direction * 36.;
        let target =
            if (backward && distance > 0.) || (!backward && distance < f64::from(self.total)) {
                // The native sampler leaves the zero-initialized target untouched if
                // the rounded input exceeds the sum of the segment lengths.
                self.point_at(distance as f32)
                    .unwrap_or_else(Vec3::new_zeros)
            } else {
                let last = self.points.len() - 1;
                let (start, end) = if backward {
                    (self.points[1], self.points[0])
                } else {
                    (self.points[last - 1], self.points[last])
                };
                if passed_route_end(start, end, position) {
                    return Ok(None);
                }
                end
            };
        Ok(Some(Vec3::scalar_mul(
            speed,
            &native_normalized(Vec3::sub(&target, &position)),
        )))
    }

    /// Ordinary native work2; position installation remains external.
    pub fn steer(
        &self,
        position: Vec3,
        forward: Vec3,
        speed: f32,
        visible: bool,
        pending_removal: bool,
    ) -> Result<ScriptRouteSteering> {
        match self.steer_with_follow(position, forward, speed, visible, pending_removal, None)? {
            ScriptFollowSteering::Movement(steering) => Ok(steering),
            ScriptFollowSteering::Refresh => unreachable!("ordinary routes do not follow a target"),
        }
    }

    /// Refresh must execute the forced follow request before velocity integration.
    pub fn steer_follow(
        &self,
        position: Vec3,
        forward: Vec3,
        speed: f32,
        visible: bool,
        pending_removal: bool,
        target: Vec3,
    ) -> Result<ScriptFollowSteering> {
        self.steer_with_follow(
            position,
            forward,
            speed,
            visible,
            pending_removal,
            Some(target),
        )
    }

    fn steer_with_follow(
        &self,
        position: Vec3,
        forward: Vec3,
        speed: f32,
        visible: bool,
        pending_removal: bool,
        target: Option<Vec3>,
    ) -> Result<ScriptFollowSteering> {
        if let Some(target) = target {
            ensure!(
                finite(position) && finite(target),
                "Nonfinite PAL3 follow input"
            );
            // Native near-test ignores target Y and retains unspilled X/Z differences.
            let x = f64::from(target.x) - f64::from(position.x);
            let z = f64::from(target.z) - f64::from(position.z);
            if z * z + x * x + f64::from(position.y).powi(2) < 12. * 12. {
                return Ok(ScriptFollowSteering::Movement(
                    ScriptRouteSteering::Finished(None),
                ));
            }
        }
        if pending_removal && !visible {
            return Ok(ScriptFollowSteering::Movement(
                ScriptRouteSteering::Finished(None),
            ));
        }
        ensure!(
            finite(position) && finite(forward) && speed.is_finite(),
            "Nonfinite PAL3 route steering input"
        );
        let ahead = self
            .project(look_ahead(position, forward))
            .context("PAL3 route prediction has no finite projection")?;
        if ahead.distance < 6. && dot(ahead.direction, forward) > 0.5 {
            return Ok(ScriptFollowSteering::Movement(
                ScriptRouteSteering::Velocity(Vec3::scalar_mul(speed, &forward)),
            ));
        }
        let current = self
            .project(position)
            .context("PAL3 route position has no finite projection")?;
        let distance = f64::from(current.along) + 36.;
        let target = if distance < f64::from(self.total) {
            self.point_at(distance as f32).unwrap_or(Vec3::new_zeros())
        } else {
            if target.is_some() {
                return Ok(ScriptFollowSteering::Refresh);
            }
            let end = self.points[self.points.len() - 1];
            let start = self.points[self.points.len() - 2];
            if passed_route_end(start, end, position) {
                return Ok(ScriptFollowSteering::Movement(
                    ScriptRouteSteering::Finished(Some(end)),
                ));
            }
            end
        };
        Ok(ScriptFollowSteering::Movement(
            ScriptRouteSteering::Velocity(Vec3::scalar_mul(
                speed,
                &native_normalized(Vec3::sub(&target, &position)),
            )),
        ))
    }
}

fn look_ahead(position: Vec3, forward: Vec3) -> Vec3 {
    // Both originals retain only the X product at extended precision until addition.
    Vec3::new(
        (f64::from(forward.x) * 36. + f64::from(position.x)) as f32,
        forward.y * 36. + position.y,
        forward.z * 36. + position.z,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(v: Vec3) -> [u32; 3] {
        [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
    }

    #[test]
    fn script_follow_visible_route_refresh_precedes_force_and_preserves_retry() {
        let mut state = ScriptFollowState {
            retries: 31,
            ..Default::default()
        };
        let target = Vec3::new(78., 30., 78.);
        assert_eq!(
            state.request(target, 2, true, true, true, || true),
            ScriptFollowPlan::Direct
        );
        assert_eq!(state.retries, 31);
        assert!(state.tracking);
        assert_eq!(bits(state.target), bits(target));
        assert_eq!(state.layer, 2);
    }

    #[test]
    fn script_follow_retry_boundary_and_stop_preserve_retained_metadata() {
        let mut state = ScriptFollowState {
            retries: 29,
            ..Default::default()
        };
        let target = Vec3::new(78., 30., 78.);
        assert_eq!(
            state.request(target, 2, true, true, false, || false),
            ScriptFollowPlan::Retain
        );
        assert_eq!(state.retries, 30);
        assert_eq!(bits(state.target), bits(target));
        state.stop();
        assert!(!state.tracking);
        assert_eq!(state.retries, 30);
        assert_eq!(bits(state.target), bits(target));
        assert_eq!(state.layer, 2);
        assert_eq!(
            state.request(target, 2, true, false, false, || panic!("other layer")),
            ScriptFollowPlan::Rebuild
        );
        assert_eq!(state.retries, 0);
        state.retries = 29;
        assert_eq!(
            state.request(target, 2, true, true, true, || false),
            ScriptFollowPlan::Rebuild
        );
        assert_eq!(state.retries, 0);
        state.retries = 29;
        assert_eq!(
            state.request(target, 2, false, true, false, || panic!("no route")),
            ScriptFollowPlan::Rebuild
        );
        assert_eq!(state.retries, 0);
    }

    #[test]
    fn script_follow_fast_lane_precedes_endpoint_refresh_without_snapping() {
        let route = ScriptRoute::new(&[
            Vec3::new(0., 0., 0.),
            Vec3::new(0., 0., 100.),
            Vec3::new(0., 0., 200.),
        ])
        .unwrap();
        let target = Vec3::new(0., 999., 400.);
        assert!(matches!(
            route
                .steer_follow(
                    Vec3::new(0., 0., 165.),
                    Vec3::BACK,
                    80.,
                    true,
                    false,
                    target
                )
                .unwrap(),
            ScriptFollowSteering::Movement(ScriptRouteSteering::Velocity(_))
        ));
        assert!(matches!(
            route
                .steer_follow(
                    Vec3::new(0., 0., 165.),
                    Vec3::FRONT,
                    80.,
                    true,
                    false,
                    target
                )
                .unwrap(),
            ScriptFollowSteering::Refresh
        ));
        assert!(matches!(
            route
                .steer_follow(
                    Vec3::new(0., 0., 201.),
                    Vec3::FRONT,
                    80.,
                    true,
                    false,
                    target
                )
                .unwrap(),
            ScriptFollowSteering::Refresh
        ));
    }

    #[test]
    fn script_follow_near_retirement_ignores_target_height_but_not_physical_height() {
        let route = ScriptRoute::new(&[Vec3::new_zeros(), Vec3::new(0., 0., 100.)]).unwrap();
        let target = Vec3::new(0., 999., 0.);
        assert!(matches!(
            route
                .steer_follow(Vec3::new_zeros(), Vec3::BACK, 80., true, false, target)
                .unwrap(),
            ScriptFollowSteering::Movement(ScriptRouteSteering::Finished(None))
        ));
        assert!(matches!(
            route
                .steer_follow(Vec3::new(0., 12., 0.), Vec3::BACK, 80., true, false, target)
                .unwrap(),
            ScriptFollowSteering::Movement(ScriptRouteSteering::Velocity(_))
        ));
    }

    #[test]
    #[ignore = "requires PAL3_TRACKED_ROUTE_ORACLE from original steering and actual follow refresh"]
    fn script_follow_steering_matches_original_branches_and_forced_request_order() {
        use crate::openpal3::scene::{ScriptPathCell, script_line_visible};

        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_TRACKED_ROUTE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vector = |v: &serde_json::Value| {
            Vec3::new(
                v[0].as_f64().unwrap() as f32,
                v[1].as_f64().unwrap() as f32,
                v[2].as_f64().unwrap() as f32,
            )
        };
        for case in native["cases"].as_array().unwrap() {
            let points = case["path"]
                .as_array()
                .unwrap()
                .iter()
                .map(vector)
                .collect::<Vec<_>>();
            let route = ScriptRoute::new(&points).unwrap();
            let position = vector(&case["position"]);
            let target = vector(&case["target"]);
            let steering = if case["tracking"] == 0 {
                ScriptFollowSteering::Movement(
                    route
                        .steer(
                            position,
                            vector(&case["forward"]),
                            80.,
                            case["visible"] == 1,
                            case["pending"] == 1,
                        )
                        .unwrap(),
                )
            } else {
                route
                    .steer_follow(
                        position,
                        vector(&case["forward"]),
                        80.,
                        case["visible"] == 1,
                        case["pending"] == 1,
                        target,
                    )
                    .unwrap()
            };
            match steering {
                ScriptFollowSteering::Movement(ScriptRouteSteering::Velocity(velocity)) => {
                    assert!(
                        case["branch"] == "fast" || case["branch"] == "route",
                        "{case}"
                    );
                    assert_eq!(
                        serde_json::json!(bits(velocity)),
                        case["after"]["saved_velocity"],
                        "{case}"
                    );
                }
                ScriptFollowSteering::Movement(ScriptRouteSteering::Finished(snap)) => {
                    assert_eq!(case["result"], 1, "{case}");
                    assert_eq!(snap.is_some(), case["branch"] == "finish", "{case}");
                    if let Some(snap) = snap {
                        assert_eq!(
                            serde_json::json!([bits(snap)]),
                            case["candidates"],
                            "{case}"
                        );
                    } else {
                        assert!(case["candidates"].as_array().unwrap().is_empty(), "{case}");
                    }
                }
                ScriptFollowSteering::Refresh => {
                    assert_eq!(case["branch"], "refresh", "{case}");
                    let mut state = ScriptFollowState {
                        target,
                        layer: 0,
                        tracking: true,
                        retries: 30,
                    };
                    let start = (
                        (position.x / 12.).trunc() as i32,
                        (position.z / 12.).trunc() as i32,
                    );
                    let end = (
                        (target.x / 12.).trunc() as i32,
                        (target.z / 12.).trunc() as i32,
                    );
                    let mut events = vec!["refresh", "follow"];
                    let plan = state.request(target, 0, true, true, true, || {
                        events.push("visibility");
                        script_line_visible(start, end, |(x, z)| {
                            if !(0..8).contains(&x) || !(0..8).contains(&z) {
                                return None;
                            }
                            let blocked = (case["terrain"] == "wall" && x == 3)
                                || (case["terrain"] == "start" && (x, z) == start);
                            Some(ScriptPathCell::from_object(
                                if blocked { 0 } else { 3 },
                                None,
                            ))
                        })
                    });
                    if plan == ScriptFollowPlan::Rebuild {
                        events.push("plan");
                    }
                    let actual = case["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|event| event["kind"].as_str().unwrap())
                        .collect::<Vec<_>>();
                    assert_eq!(events, actual, "{case}");
                    let follow = &case["events"][1];
                    assert_eq!(follow["forced"], 1, "{case}");
                    assert_eq!(follow["retained_pointer"], true, "{case}");
                    assert_eq!(
                        serde_json::json!(bits(state.target)),
                        follow["target"],
                        "{case}"
                    );
                    assert_eq!(u64::from(state.layer), follow["layer"], "{case}");
                    assert_eq!(follow["mode"], case["before"]["locomotion"], "{case}");
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_MONSTER_PATH_OWNER_ORACLE from local original request calls"]
    fn script_follow_matches_original_request_dispatch_and_retained_state() {
        use crate::openpal3::scene::{ScriptPathCell, script_line_visible};

        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MONSTER_PATH_OWNER_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            if case["request"] != "follow" {
                continue;
            }
            let target = Vec3::new(
                case["target"][0].as_f64().unwrap() as f32,
                case["target"][1].as_f64().unwrap() as f32,
                case["target"][2].as_f64().unwrap() as f32,
            );
            let mut state = ScriptFollowState {
                retries: case["counter"].as_i64().unwrap() as i32,
                ..Default::default()
            };
            let mut events = Vec::new();
            let plan = state.request(
                target,
                0,
                case["before"]["work"] == 2,
                true,
                case["forced"] == true,
                || {
                    events.push("visibility");
                    script_line_visible((1, 1), (6, 6), |(x, z)| {
                        if !(0..8).contains(&x) || !(0..8).contains(&z) {
                            return None;
                        }
                        let blocked = (case["terrain"] == "wall" && x == 3)
                            || (case["terrain"] == "start" && (x, z) == (1, 1));
                        Some(ScriptPathCell::from_object(
                            if blocked { 0 } else { 2 },
                            None,
                        ))
                    })
                },
            );
            if plan == ScriptFollowPlan::Rebuild {
                events.push("plan");
            }
            assert_eq!(serde_json::json!(events), case["request_events"], "{case}");
            assert_eq!(i64::from(state.retries), case["retry"], "{case}");
            assert_eq!(u64::from(state.tracking), case["tracked"], "{case}");
            assert_eq!(
                serde_json::json!(bits(state.target)),
                case["after"]["target"]
            );
            assert_eq!(
                u64::from(state.tracking),
                case["retired_tracking"],
                "{case}"
            );
            state.stop();
            assert_eq!(
                u64::from(state.tracking),
                case["stopped_tracking"],
                "{case}"
            );
            assert_eq!(i64::from(state.retries), case["retry"], "{case}");
        }
    }

    #[test]
    #[ignore = "requires PAL3_TRACKED_ROUTE_ORACLE from actual NPC/party refresh frames"]
    fn script_follow_refresh_composes_with_original_frame_velocity_and_search_failure() {
        use crate::openpal3::scene::{
            ScriptMotionMode, ScriptPathCell, ScriptVelocity, find_script_path, script_line_visible,
        };

        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_TRACKED_ROUTE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vector = |v: &serde_json::Value| {
            Vec3::new(
                v[0].as_f64().unwrap() as f32,
                v[1].as_f64().unwrap() as f32,
                v[2].as_f64().unwrap() as f32,
            )
        };
        let raw_vector = |v: &serde_json::Value| {
            Vec3::new(
                f32::from_bits(v[0].as_u64().unwrap() as u32),
                f32::from_bits(v[1].as_u64().unwrap() as u32),
                f32::from_bits(v[2].as_u64().unwrap() as u32),
            )
        };
        for case in native["frames"].as_array().unwrap() {
            let route = ScriptRoute::new(
                &case["path"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(vector)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let position = vector(&case["position"]);
            let target = vector(&case["target"]);
            let start = (
                (position.x / 12.).trunc() as i32,
                (position.z / 12.).trunc() as i32,
            );
            let end = (
                (target.x / 12.).trunc() as i32,
                (target.z / 12.).trunc() as i32,
            );
            let cell = |(x, z)| {
                if !(0..8).contains(&x) || !(0..8).contains(&z) {
                    return None;
                }
                let blocked = (case["terrain"] == "wall" && x == 3)
                    || (case["terrain"] == "start" && (x, z) == start);
                Some(ScriptPathCell::from_object(
                    if blocked { 0 } else { 3 },
                    None,
                ))
            };
            let mut velocity = ScriptVelocity {
                current: raw_vector(&case["before"]["velocity"]),
                desired: raw_vector(&case["before"]["saved_velocity"]),
                acceleration: raw_vector(&case["before"]["acceleration"]),
            };
            let mut follow = ScriptFollowState {
                target,
                layer: 0,
                tracking: true,
                retries: 30,
            };
            let mut active = true;
            let mut speed = 80.;
            let mut events = Vec::new();
            match route
                .steer_follow(
                    position,
                    vector(&case["forward"]),
                    speed,
                    true,
                    false,
                    target,
                )
                .unwrap()
            {
                ScriptFollowSteering::Movement(ScriptRouteSteering::Velocity(desired)) => {
                    events.extend(["fast", "acceleration"]);
                    velocity.set_desired(desired, 800.);
                }
                ScriptFollowSteering::Refresh => {
                    events.extend(["refresh", "follow"]);
                    let plan = follow.request(target, 0, true, true, true, || {
                        events.push("visibility");
                        script_line_visible(start, end, cell)
                    });
                    if plan == ScriptFollowPlan::Rebuild {
                        events.push("plan");
                        active = find_script_path(start, end, cell).unwrap().is_some();
                        if !active {
                            events.push("retire");
                            velocity.clear();
                            speed = 0.;
                        }
                    }
                }
                _ => panic!("fixture must continue or refresh: {case}"),
            }
            let mode = if case["primary"] == 2 {
                ScriptMotionMode::Party
            } else {
                ScriptMotionMode::Npc
            };
            let delta = case["delta"].as_f64().unwrap() as f32;
            if active || matches!(mode, ScriptMotionMode::Npc) {
                velocity.advance(mode, speed, delta);
            }
            let candidates = velocity
                .candidate(position, delta)
                .into_iter()
                .map(bits)
                .collect::<Vec<_>>();
            if !candidates.is_empty() {
                events.push("integration");
            }
            let actual_events = case["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|event| event["kind"].as_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(events, actual_events, "{case}");
            assert_eq!(
                serde_json::json!(bits(velocity.current)),
                case["after"]["velocity"],
                "{case}"
            );
            assert_eq!(
                serde_json::json!(bits(velocity.desired)),
                case["after"]["saved_velocity"],
                "{case}"
            );
            assert_eq!(
                serde_json::json!(bits(velocity.acceleration)),
                case["after"]["acceleration"],
                "{case}"
            );
            assert_eq!(serde_json::json!(candidates), case["candidates"], "{case}");
            assert_eq!(case["after"]["work"], if active { 2 } else { 0 }, "{case}");
            assert_eq!(i64::from(follow.retries), case["after"]["retry"], "{case}");
            assert_eq!(
                u64::from(follow.tracking),
                case["after"]["field_5b4"],
                "{case}"
            );
        }
    }

    #[test]
    fn script_route_preserves_vertex_tangents_and_unclamped_sampling() {
        let route = ScriptRoute::new(&[
            Vec3::new(0., 0., 0.),
            Vec3::new(0., 0., 40.),
            Vec3::new(40., 0., 80.),
        ])
        .unwrap();
        let vertex = route.project(Vec3::new(0., 0., 40.)).unwrap();
        assert_eq!(vertex.along, 40.);
        assert_eq!(bits(vertex.direction), bits(Vec3::new(0., 0., 1.)));
        assert_eq!(
            bits(route.point_at(-12.).unwrap()),
            bits(Vec3::new(0., 0., -12.))
        );
        assert!(route.point_at(route.total + 1.).is_none());
    }

    #[test]
    fn script_route_distinguishes_hidden_removal_and_arrival_snap() {
        let route = ScriptRoute::new(&[
            Vec3::new(0., 0., 0.),
            Vec3::new(0., 0., 100.),
            Vec3::new(0., 0., 200.),
        ])
        .unwrap();
        let position = Vec3::new(0., 0., 199.95);
        let ScriptRouteSteering::Finished(Some(snap)) =
            route.steer(position, Vec3::BACK, 80., true, false).unwrap()
        else {
            panic!("near-end actor should retire with a snap attempt");
        };
        assert_eq!(bits(snap), bits(Vec3::new(0., 0., 200.)));
        assert!(matches!(
            route.steer(position, Vec3::BACK, 80., false, true).unwrap(),
            ScriptRouteSteering::Finished(None)
        ));
        assert!(matches!(
            route
                .steer(Vec3::new(0., 0., 20.), Vec3::BACK, 80., false, false)
                .unwrap(),
            ScriptRouteSteering::Velocity(_)
        ));
    }

    #[test]
    fn script_route_turns_before_a_corner_and_uses_a_strict_six_unit_fast_lane() {
        let corner = ScriptRoute::new(&[
            Vec3::new(0., 0., 0.),
            Vec3::new(0., 0., 40.),
            Vec3::new(40., 0., 80.),
        ])
        .unwrap();
        let ScriptRouteSteering::Velocity(turn) = corner
            .steer(Vec3::new(0., 0., 20.), Vec3::BACK, 80., true, false)
            .unwrap()
        else {
            panic!("actor before corner should still move");
        };
        assert!(turn.x > 0. && turn.z > 0.);
        let line = ScriptRoute::new(&[
            Vec3::new(0., 0., 0.),
            Vec3::new(0., 0., 100.),
            Vec3::new(0., 0., 200.),
        ])
        .unwrap();
        for (x, inside) in [(5.9999995, true), (6., false)] {
            let ScriptRouteSteering::Velocity(velocity) = line
                .steer(Vec3::new(x, 0., 20.), Vec3::BACK, 80., true, false)
                .unwrap()
            else {
                panic!("actor alongside route should still move");
            };
            assert_eq!(velocity.x == 0., inside);
            assert!(velocity.z > 0.);
        }
    }

    #[test]
    fn authored_patrol_matches_retail_replay_in_both_directions() {
        let line = [Vec3::new_zeros(), Vec3::new(0., 0., 100.)];
        let elbow = [
            Vec3::new(0., 100., 0.),
            Vec3::new(0., -60., 60.),
            Vec3::new(60., 20., 60.),
        ];
        let cases = [
            (
                &elbow[..],
                Vec3::new(0., 0., 40.),
                Vec3::BACK,
                false,
                Some([37.481705, 0., 46.85213]),
            ),
            (
                &elbow[..],
                Vec3::new(20., 0., 60.),
                Vec3::new(-1., 0., 0.),
                true,
                Some([-46.85213, 0., -37.481705]),
            ),
            (
                &line[..],
                Vec3::new(6., 0., 40.),
                Vec3::BACK,
                false,
                Some([-9.863939, 0., 59.183636]),
            ),
            (
                &line[..],
                Vec3::new(5.99, 0., 40.),
                Vec3::BACK,
                false,
                Some([0., 0., 60.]),
            ),
            (
                &line[..],
                Vec3::new(-18., 0., 40.),
                Vec3::new(0.5, 0., 0.5),
                false,
                Some([26.832815, 0., 53.66563]),
            ),
            (&line[..], Vec3::new(10., 0., 103.), Vec3::BACK, false, None),
        ];
        for pal3a in [false, true] {
            for (points, position, forward, backward, expected) in cases {
                let route = ScriptRoute::new_patrol(points.to_vec(), pal3a).unwrap();
                let actual = route
                    .patrol_velocity(position, forward, 60., backward)
                    .unwrap();
                match (actual, expected) {
                    (Some(actual), Some(expected)) => {
                        for (a, e) in [actual.x, actual.y, actual.z].into_iter().zip(expected) {
                            assert!((a - e).abs() < 0.00001, "{actual:?} vs {expected:?}");
                        }
                    }
                    (None, None) => {}
                    other => panic!("unexpected patrol steering: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn authored_patrol_preserves_duplicate_terminal_segments() {
        let start = Vec3::new_zeros();
        let end = Vec3::new(0., 0., 100.);
        for pal3a in [false, true] {
            let route = ScriptRoute::new_patrol(vec![start, start, end], pal3a).unwrap();
            assert!(
                route
                    .patrol_velocity(start, Vec3::new(0., 0., -1.), 60., true)
                    .unwrap()
                    .is_none()
            );
            let route = ScriptRoute::new_patrol(vec![start, end, end], pal3a).unwrap();
            let velocity = route
                .patrol_velocity(Vec3::new(0., 0., 19.), Vec3::BACK, 60., false)
                .unwrap()
                .unwrap();
            assert_eq!(bits(velocity), bits(Vec3::new(0., 0., 60.)));
        }
    }

    #[test]
    fn script_route_uses_the_native_up_vector_for_zero_steering_direction() {
        let route = ScriptRoute::new(&[
            Vec3::new(0., 0., 0.),
            Vec3::new(12., 0., 0.),
            Vec3::new(12., 0., 6.),
            Vec3::new(0., 0., 6.),
            Vec3::new(0., 0., 0.),
            Vec3::new(0., 0., 12.),
        ])
        .unwrap();
        let ScriptRouteSteering::Velocity(velocity) = route
            .steer(Vec3::new_zeros(), Vec3::FRONT, 80., true, false)
            .unwrap()
        else {
            panic!("looped route should still move");
        };
        assert_eq!(bits(velocity), bits(Vec3::new(0., 80., 0.)));
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_ROUTE_ORACLE from local original geometry/follower calls"]
    fn script_route_matches_original_geometry_and_follower_decisions() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_ROUTE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let from_bits = |v: &serde_json::Value| {
            Vec3::new(
                f32::from_bits(v[0].as_u64().unwrap() as u32),
                f32::from_bits(v[1].as_u64().unwrap() as u32),
                f32::from_bits(v[2].as_u64().unwrap() as u32),
            )
        };
        let route = |value: &serde_json::Value| {
            ScriptRoute::new(
                &value
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| {
                        Vec3::new(
                            v[0].as_f64().unwrap() as f32,
                            v[1].as_f64().unwrap() as f32,
                            v[2].as_f64().unwrap() as f32,
                        )
                    })
                    .collect::<Vec<_>>(),
            )
            .unwrap()
        };
        for case in native["geometry"].as_array().unwrap() {
            let work = route(&case["path"]);
            assert_eq!(u64::from(work.total.to_bits()), case["total"]);
            for (i, segment) in work.segments.iter().enumerate() {
                assert_eq!(u64::from(segment.length.to_bits()), case["lengths"][i + 1]);
                assert_eq!(
                    bits(segment.direction),
                    bits(from_bits(&case["directions"][i + 1]))
                );
            }
            for query in case["projections"].as_array().unwrap() {
                let value = &query["position"];
                let position = Vec3::new(
                    value[0].as_f64().unwrap() as f32,
                    value[1].as_f64().unwrap() as f32,
                    value[2].as_f64().unwrap() as f32,
                );
                let result = work.project(position).unwrap();
                assert_eq!(
                    bits(result.point),
                    bits(from_bits(&query["point"])),
                    "{query}"
                );
                assert_eq!(bits(result.direction), bits(from_bits(&query["direction"])));
                assert_eq!(u64::from(result.along.to_bits()), query["arc"], "{query}");
                assert_eq!(result.distance < 6., query["near"] == true, "{query}");
            }
            for sample in case["samples"].as_array().unwrap() {
                let distance = f32::from_bits(sample["distance"].as_u64().unwrap() as u32);
                let result = work.point_at(distance);
                assert_eq!(result.is_none(), sample["point"].is_null(), "{sample}");
                if let Some(result) = result {
                    assert_eq!(bits(result), bits(from_bits(&sample["point"])), "{sample}");
                }
            }
        }
        for case in native["steering"].as_array().unwrap() {
            let result = route(&case["path"])
                .steer(
                    from_bits(&case["position"]),
                    from_bits(&case["forward"]),
                    f32::from_bits(case["speed"].as_u64().unwrap() as u32),
                    case["visible"] == true,
                    case["pending"] == true,
                )
                .unwrap();
            match result {
                ScriptRouteSteering::Velocity(velocity) => {
                    assert_eq!(case["finished"], false, "{case}");
                    assert_eq!(bits(velocity), bits(from_bits(&case["velocity"])), "{case}");
                }
                ScriptRouteSteering::Finished(snap) => {
                    assert_eq!(case["finished"], true, "{case}");
                    assert_eq!(snap.is_some(), !case["snap"].as_array().unwrap().is_empty());
                    if let Some(snap) = snap {
                        assert_eq!(bits(snap), bits(from_bits(&case["snap"][0])), "{case}");
                    }
                }
            }
        }
    }
}
