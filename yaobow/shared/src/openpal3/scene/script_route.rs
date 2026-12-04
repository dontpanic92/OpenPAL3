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

impl ScriptRoute {
    pub fn new(points: &[Vec3]) -> Result<Self> {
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
                finite(delta) && stored_length.is_finite() && stored_length > 0.,
                "Unsupported degenerate PAL3 route segment"
            );
            let scale = 1. / distance;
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
            // Native 408190 does not spill the differences before this dot product.
            let projection = (f64::from(position.z) - f64::from(pair[0].z))
                * f64::from(segment.direction.z)
                + (f64::from(position.y) - f64::from(pair[0].y)) * f64::from(segment.direction.y)
                + (f64::from(position.x) - f64::from(pair[0].x)) * f64::from(segment.direction.x);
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
            let fraction = remaining / f64::from(segment.length);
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

    /// Ordinary native work2 only; behavior5b4 replanning and position installation are external.
    pub fn steer(
        &self,
        position: Vec3,
        forward: Vec3,
        speed: f32,
        visible: bool,
        pending_removal: bool,
    ) -> Result<ScriptRouteSteering> {
        if pending_removal && !visible {
            return Ok(ScriptRouteSteering::Finished(None));
        }
        ensure!(
            finite(position) && finite(forward) && speed.is_finite(),
            "Nonfinite PAL3 route steering input"
        );
        // Native 4138ea uses 12 * 3, with only the X product retained until addition.
        let prediction = Vec3::new(
            (f64::from(forward.x) * 36. + f64::from(position.x)) as f32,
            forward.y * 36. + position.y,
            forward.z * 36. + position.z,
        );
        let ahead = self
            .project(prediction)
            .context("PAL3 route prediction has no finite projection")?;
        if ahead.distance < 6. && dot(ahead.direction, forward) > 0.5 {
            return Ok(ScriptRouteSteering::Velocity(Vec3::scalar_mul(
                speed, &forward,
            )));
        }
        let current = self
            .project(position)
            .context("PAL3 route position has no finite projection")?;
        let distance = f64::from(current.along) + 36.;
        let target = if distance < f64::from(self.total) {
            self.point_at(distance as f32).unwrap_or(Vec3::new_zeros())
        } else {
            let end = self.points[self.points.len() - 1];
            let start = self.points[self.points.len() - 2];
            let segment = Vec3::sub(&end, &start);
            let unspilled_length = length(segment);
            let stored_length = unspilled_length as f32;
            let reached = unspilled_length < f64::from(0.00005_f32) || {
                let projection =
                    dot(segment, Vec3::sub(&position, &start)) / f64::from(stored_length);
                projection >= 0. && projection - f64::from(stored_length) > f64::from(-0.1_f32)
            };
            if reached {
                return Ok(ScriptRouteSteering::Finished(Some(end)));
            }
            end
        };
        let delta = Vec3::sub(&target, &position);
        let magnitude = length(delta);
        let direction = if magnitude.abs() < f64::from(0.005_f32) {
            Vec3::UP
        } else {
            Vec3::new(
                (f64::from(delta.x) / magnitude) as f32,
                (f64::from(delta.y) / magnitude) as f32,
                (f64::from(delta.z) / magnitude) as f32,
            )
        };
        Ok(ScriptRouteSteering::Velocity(Vec3::scalar_mul(
            speed, &direction,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(v: Vec3) -> [u32; 3] {
        [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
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
