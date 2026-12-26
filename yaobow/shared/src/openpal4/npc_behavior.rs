use std::{collections::HashMap, rc::Rc};

use crosscom::ComRc;
use fileformats::{
    npc::{NpcInfo, NpcPathwayFile, NpcPathwayGeometry},
    utils::Pal4NodeProperty,
};
use radiance::{
    comdef::{IEntity, IEntityExt},
    math::Vec3,
};

type Paths = HashMap<String, Rc<Path>>;
const LOOK_AHEAD: f32 = 2.5;

struct Segment {
    a: Vec3,
    b: Vec3,
    direction: Vec3,
    length: f32,
    start: f32,
}

pub(super) struct Path {
    segments: Vec<Segment>,
    length: f32,
    radius: f32,
}

impl Path {
    fn new(geometry: NpcPathwayGeometry) -> anyhow::Result<Self> {
        anyhow::ensure!(
            geometry.closed == 0 && geometry.radius.is_finite() && geometry.radius > 0.,
            "expected an open pedestrian route with positive radius"
        );
        let mut length = 0.;
        let mut segments = Vec::new();
        for pair in geometry.points.windows(2) {
            let a = Vec3::from(pair[0]);
            let b = Vec3::from(pair[1]);
            let delta = Vec3::sub(&b, &a);
            let size = delta.norm();
            anyhow::ensure!(size.is_finite() && size > 0., "invalid pedestrian segment");
            segments.push(Segment {
                a,
                b,
                direction: Vec3::scalar_mul(1. / size, &delta),
                length: size,
                start: length,
            });
            length += size;
        }
        anyhow::ensure!(
            !segments.is_empty() && length.is_finite(),
            "empty or invalid pedestrian route"
        );
        Ok(Self {
            segments,
            length,
            radius: geometry.radius,
        })
    }

    fn project(&self, position: Vec3) -> (Vec3, f32, f32) {
        let mut nearest = (Vec3::new_zeros(), 0., f32::INFINITY);
        for s in &self.segments {
            let along = Vec3::dot(&Vec3::sub(&position, &s.a), &s.direction);
            let along = along.clamp(0., s.length);
            let point = if along == s.length {
                s.b
            } else {
                Vec3::add(&s.a, &Vec3::scalar_mul(along, &s.direction))
            };
            let distance = Vec3::sub(&position, &point).norm();
            if distance < nearest.2 {
                nearest = (point, s.start + along, distance);
            }
        }
        nearest
    }

    fn at(&self, distance: f32) -> Vec3 {
        if distance >= self.length {
            return self.segments.last().unwrap().b;
        }
        let distance = distance.max(0.);
        let i = self
            .segments
            .partition_point(|s| s.start + s.length <= distance);
        let s = &self.segments[i];
        Vec3::add(
            &s.a,
            &Vec3::scalar_mul((distance - s.start) / s.length, &Vec3::sub(&s.b, &s.a)),
        )
    }

    fn correction(&self, position: Vec3, velocity: Vec3, advance: Option<f32>) -> Vec3 {
        let future = Vec3::add(&position, &Vec3::scalar_mul(LOOK_AHEAD, &velocity));
        let (projected, future_arc, distance) = self.project(future);
        let inside = distance < self.radius;
        let target = if let Some(offset) = advance {
            let (_, arc, _) = self.project(position);
            let advances = if offset > 0. {
                future_arc > arc
            } else {
                future_arc < arc
            };
            if inside && advances {
                return Vec3::new_zeros();
            }
            self.at(arc + offset)
        } else if inside {
            return Vec3::new_zeros();
        } else {
            projected
        };
        Vec3::sub(&Vec3::sub(&target, &position), &velocity)
    }
}

pub(super) fn decode_paths(file: NpcPathwayFile) -> Paths {
    file.pathways
        .into_iter()
        .filter_map(|entry| {
            let name = entry
                .name
                .to_string()
                .map_err(|e| log::warn!("PAL4 NPC route name: {e}"))
                .ok()?;
            let geometry = entry.geometry?;
            match Path::new(geometry) {
                Ok(path) => Some((name, Rc::new(path))),
                Err(error) => {
                    log::debug!("PAL4 NPC route {name:?} not supported: {error}");
                    None
                }
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Phase {
    Paused,
    Waiting { elapsed: f32, reseed: bool },
    Running(f32),
    Finished,
}

pub(super) struct Pedestrian {
    path: Rc<Path>,
    max_force: f32,
    max_speed: f32,
    pathfollow: bool,
    direction: f32,
    wait_mode: i32,
    wait_time: f32,
    expected_time: f32,
    phase: Phase,
    position: Vec3,
    heading: Vec3,
    speed: f32,
    acceleration: Vec3,
}

impl Pedestrian {
    pub(super) fn from_info(
        npc: &NpcInfo,
        heading: Vec3,
        find_path: impl FnOnce(&str) -> Option<Rc<Path>>,
    ) -> Option<Self> {
        let group = npc.sole_mode_zero_group()?;
        if group.condition != Some(-1) {
            return None;
        }
        let mut members = group.members();
        let member = members.next()?;
        if members.next().is_some() || member.kind != Some(0) {
            return None;
        }
        let params = member.parameters?;
        let float = |key| {
            params
                .get_property_by_name(key)
                .and_then(Pal4NodeProperty::f32)
        };
        let max_force = float("AABPedestrian_NPC_walk_max_force")?;
        let max_speed = float("AABPedestrian_NPC_walk_max_speed")?;
        let pathfollow = params
            .get_property_by_name("AABPedestrian_NPC_walk_pathfollow")?
            .i32()?
            > 0;
        let wait_mode = member.wait_mode?;
        let wait_time = member.wait_time?;
        let expected_time = member.expected_time?;
        if !(1..=3).contains(&wait_mode)
            || [max_force, max_speed, wait_time, expected_time]
                .into_iter()
                .any(|value| !value.is_finite())
            || max_force < 0.
            || max_speed <= 0.
            || npc
                .position
                .iter()
                .chain(&npc.rotation)
                .any(|v| !v.is_finite())
        {
            return None;
        }
        let path_name = group.path_name?.to_string().ok()?;
        let path = find_path(&path_name)?;
        Some(Self {
            path,
            max_force,
            max_speed,
            pathfollow,
            direction: 1.,
            wait_mode,
            wait_time,
            expected_time,
            phase: Phase::Waiting {
                elapsed: 0.,
                reseed: false,
            },
            position: npc.position.into(),
            heading,
            speed: 0.,
            acceleration: Vec3::new_zeros(),
        })
    }

    pub(super) fn pause(&mut self) {
        self.phase = Phase::Paused;
    }

    pub(super) fn restart(&mut self) {
        self.phase = Phase::Waiting {
            elapsed: 0.,
            reseed: true,
        };
    }

    fn step(&mut self, delta: f32, floor: impl FnOnce(Vec3) -> Vec3) -> Option<Vec3> {
        if !delta.is_finite() || delta <= 0. {
            return None;
        }
        let time = match self.phase {
            Phase::Paused => return None,
            Phase::Waiting { elapsed, reseed } => {
                let elapsed = elapsed + delta;
                if self.wait_mode == 3 || elapsed >= self.wait_time {
                    self.acceleration = Vec3::new_zeros();
                    self.direction = 1.;
                    self.phase = Phase::Running(0.);
                } else {
                    self.phase = Phase::Waiting { elapsed, reseed };
                }
                return None;
            }
            Phase::Finished => {
                self.phase = Phase::Waiting {
                    elapsed: 0.,
                    reseed: false,
                };
                return None;
            }
            Phase::Running(time) => time + delta,
        };

        let velocity = Vec3::scalar_mul(self.speed, &self.heading);
        let advance = self
            .pathfollow
            .then_some(self.direction * self.speed * LOOK_AHEAD);
        let correction = self.path.correction(self.position, velocity, advance);
        let mut force = Vec3::add(&self.heading, &Vec3::scalar_mul(0.5, &correction));
        force.y = 0.;
        let force = limited(
            constrain_force(force, self.heading, self.speed, self.max_speed),
            self.max_force,
        );
        self.acceleration = Vec3::add(
            &self.acceleration,
            &Vec3::scalar_mul(
                (9. * delta).clamp(0.15, 0.4),
                &Vec3::sub(&force, &self.acceleration),
            ),
        );
        let velocity = limited(
            Vec3::add(&velocity, &Vec3::scalar_mul(delta, &self.acceleration)),
            self.max_speed,
        );
        let candidate = Vec3::add(&self.position, &Vec3::scalar_mul(delta, &velocity));
        self.speed = velocity.norm();
        if self.speed > 0. {
            self.heading = Vec3::scalar_mul(1. / self.speed, &velocity);
        }
        if self.pathfollow {
            if Vec3::sub(&candidate, &self.path.segments[0].a).norm() < self.path.radius {
                self.direction = 1.;
            }
            if Vec3::sub(&candidate, &self.path.segments.last().unwrap().b).norm()
                < self.path.radius
            {
                self.direction = -1.;
            }
        }
        self.position = floor(candidate);
        self.phase = if self.expected_time >= 0. && time >= self.expected_time {
            Phase::Finished
        } else {
            Phase::Running(time)
        };
        Some(self.position)
    }

    pub(super) fn publish(
        &mut self,
        entity: &ComRc<IEntity>,
        delta: f32,
        floor: impl FnOnce(Vec3) -> Vec3,
    ) {
        if !entity.enabled() {
            return;
        }
        let reseed = matches!(self.phase, Phase::Waiting { reseed: true, .. });
        if let Some(position) = self.step(delta, floor) {
            publish_pose(entity, position, self.heading);
        } else if reseed && matches!(self.phase, Phase::Running(_)) {
            // Admission uses the current actor pose, but retains the last authored speed.
            let transform = entity.transform();
            let transform = transform.borrow();
            self.position = transform.position();
            self.heading = actor_heading(&transform);
        }
    }
}

pub(super) fn actor_heading(transform: &radiance::math::Transform) -> Vec3 {
    let basis = transform.matrix();
    Vec3::new(basis[0][2], basis[1][2], basis[2][2])
}

pub(super) fn publish_pose(entity: &ComRc<IEntity>, position: Vec3, heading: Vec3) {
    let facing = Vec3::new(position.x - heading.x, position.y, position.z - heading.z);
    entity
        .transform()
        .borrow_mut()
        .set_position(&position)
        .look_at(&facing);
}

pub(super) fn resolve_floor(
    mut position: Vec3,
    diameter: f32,
    depth: impl FnOnce(Vec3) -> Option<f32>,
) -> Vec3 {
    let mut origin = position;
    origin.y += 0.35 * diameter;
    let end_y = position.y - 2.53 * diameter;
    if let Some(depth) = depth(origin)
        && depth >= 0.
        && depth <= origin.y - end_y
    {
        position.y = origin.y - depth;
    }
    position
}

fn limited(vector: Vec3, limit: f32) -> Vec3 {
    let length = vector.norm();
    if length > limit {
        Vec3::scalar_mul(limit / length, &vector)
    } else {
        vector
    }
}

fn constrain_force(force: Vec3, heading: Vec3, speed: f32, max_speed: f32) -> Vec3 {
    let threshold = max_speed * 0.2;
    let length = force.norm();
    if speed >= threshold || length == 0. {
        return force;
    }
    let cosine = 1. - 2. * (speed / threshold).powi(20);
    let dot = Vec3::dot(&force, &heading);
    if dot >= length * cosine {
        return force;
    }
    let lateral = Vec3::sub(&force, &Vec3::scalar_mul(dot, &heading));
    let tangent = if lateral.norm() > 0. {
        Vec3::normalized(&lateral)
    } else {
        Vec3::new_zeros()
    };
    Vec3::add(
        &Vec3::scalar_mul(length * cosine, &heading),
        &Vec3::scalar_mul(length * (1. - cosine * cosine).sqrt(), &tangent),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::{binrw::BinRead, npc::NpcInfoFile};

    fn fixture() -> Pedestrian {
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let root = root.join("gamedata/scenedata/scenedata/q09/q09y");
        let read = |name| std::io::Cursor::new(std::fs::read(root.join(name)).unwrap());
        let paths = decode_paths(NpcPathwayFile::read(&mut read("pathway.pwy")).unwrap());
        let file = NpcInfoFile::read(&mut read("npcInfo.npc")).unwrap();
        let npc = file
            .data
            .iter()
            .find(|npc| npc.name.to_string().unwrap() == "4104")
            .unwrap();
        Pedestrian::from_info(npc, Vec3::BACK, |name| paths.get(name).cloned()).unwrap()
    }

    #[test]
    #[ignore = "requires original Q09Y npcInfo and pathway; set PAL4_ASSET_ROOT"]
    fn original_q09y_pedestrian_force_and_rollover() {
        let mut stock = fixture();
        let mut capped = fixture();
        let mut following = fixture();
        following.pathfollow = true;
        capped.max_force = 0.125;
        let dt = 1. / 60.;
        for tick in 1..=1510 {
            let stepped = stock.step(dt, |p| p);
            let cap_step = capped.step(dt, |p| p);
            let follow_step = following.step(dt, |p| p);
            let publishes = !matches!(tick, 1 | 1503 | 1504);
            assert_eq!(stepped.is_some(), publishes, "tick {tick}");
            assert_eq!(cap_step.is_some(), publishes, "tick {tick}");
            assert_eq!(follow_step.is_some(), publishes, "tick {tick}");
            match tick {
                2 => {
                    assert!((stock.speed - 0.0025).abs() < 1e-8);
                    assert!((capped.speed - 0.0003125).abs() < 1e-8);
                }
                301 => {
                    assert!((stepped.unwrap().z - -334.9093).abs() < 0.0005);
                    assert!((cap_step.unwrap().z - -345.4779).abs() < 0.0005);
                }
                1502 => {
                    let stock_error = Vec3::sub(
                        &stepped.unwrap(),
                        &Vec3::new(-3330.7756, 219.0762, -359.3067),
                    )
                    .norm();
                    let follow_error = Vec3::sub(
                        &follow_step.unwrap(),
                        &Vec3::new(-3274.6426, 219.0762, -337.20822),
                    )
                    .norm();
                    assert!(
                        stock_error < 0.01 && follow_error < 0.01,
                        "stock {stock_error}, follow {follow_error}"
                    );
                }
                1505 => {
                    assert!((capped.acceleration.norm() - 0.01875).abs() < 1e-6);
                    assert!((cap_step.unwrap().z - -308.08948).abs() < 0.001);
                }
                _ => {}
            }
        }
    }

    #[test]
    #[ignore = "requires original Q09Y npcInfo and pathway; set PAL4_ASSET_ROOT"]
    fn original_q09y_route_corridor_and_signed_progress() {
        let stock = fixture();
        let path = stock.path;
        let first = &path.segments[0];
        let pos = Vec3::add(
            &first.a,
            &Vec3::scalar_mul(first.length * 0.5, &first.direction),
        );
        let velocity = Vec3::scalar_mul(5., &first.direction);
        let outside = |distance| Vec3::new(first.a.x + distance, first.a.y, first.a.z);
        assert_eq!(
            path.correction(outside(29.875), Vec3::new_zeros(), None)
                .norm(),
            0.
        );
        assert_eq!(
            path.correction(outside(30.), Vec3::new_zeros(), None).x,
            -30.
        );
        assert_eq!(path.correction(pos, velocity, Some(12.5)).norm(), 0.);
        let wrong_way = path.correction(pos, velocity, Some(-12.5));
        assert!((wrong_way.x - 13.17455).abs() < 0.0005);
        assert!((wrong_way.z - -11.51882).abs() < 0.0005);
    }

    #[test]
    fn floor_resolution_preserves_candidate_on_a_miss() {
        let candidate = Vec3::new(-3., 224.0762, -4.);
        let hit = resolve_floor(candidate, 20., |origin| {
            assert_eq!(origin.y, 231.0762);
            Some(origin.y - 219.07617)
        });
        assert_eq!([hit.x, hit.y, hit.z], [candidate.x, 219.07617, candidate.z]);
        for depth in [None, Some(57.7)] {
            let miss = resolve_floor(candidate, 20., |_| depth);
            assert_eq!(
                [miss.x, miss.y, miss.z],
                [candidate.x, candidate.y, candidate.z]
            );
        }
    }
}
