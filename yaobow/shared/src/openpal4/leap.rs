use crosscom::ComRc;
use radiance::{comdef::IEntity, math::Vec3};

use super::game_context::Pal4GameContext;

const GRAVITY: f32 = 588.;
const CHARGE_SPEED: f32 = 0.4;
const FALL_LIMIT: f32 = 600.;

#[derive(Default)]
pub(super) struct Leap {
    pub override_enabled: bool,
    origin: Option<Vec3>,
    charge: Option<f32>,
    preview_ground: Option<Vec3>,
    phase: Phase,
}

#[derive(Default)]
enum Phase {
    #[default]
    Grounded,
    Flying(Flight),
    Landing,
    Failed,
}

struct Flight {
    velocity: Vec3,
    last_ascending: Vec3,
    range: f32,
    walls: bool,
    platform: Option<ComRc<IEntity>>,
}

pub(super) enum LeapStep {
    Walk,
    Hold,
    Takeoff,
    Airborne(Vec3),
    Land(Vec3),
    Fall(Vec3),
}

impl Leap {
    pub fn hud_preview(&self) -> (bool, Option<f32>) {
        (matches!(self.phase, Phase::Grounded), self.charge)
    }

    pub fn in_flight(&self) -> bool {
        matches!(self.phase, Phase::Flying(_) | Phase::Failed)
    }

    pub fn preview_ground(&self) -> Option<Vec3> {
        self.preview_ground
    }

    pub fn reset(&mut self) -> Option<Vec3> {
        self.cancel_preview();
        self.phase = Phase::Grounded;
        self.origin
    }

    pub fn cancel_preview(&mut self) {
        self.charge = None;
        self.preview_ground = None;
    }

    pub fn step(
        &mut self,
        game: &Pal4GameContext,
        leader: usize,
        from: Vec3,
        facing: Vec3,
        dt: f32,
        held: bool,
        animation_done: impl FnOnce() -> bool,
    ) -> LeapStep {
        if !dt.is_finite() || dt <= 0. {
            return if matches!(self.phase, Phase::Grounded) {
                LeapStep::Walk
            } else {
                LeapStep::Hold
            };
        }
        match &mut self.phase {
            Phase::Flying(flight) => {
                let origin = self.origin.unwrap_or(from);
                let delta = flight.advance(dt);
                flight.walls |= (from.x - origin.x).hypot(from.z - origin.z) > flight.range;
                let resolved = game.resolve_collision_step(leader, from, delta, flight.walls);
                let to = Vec3::new(from.x + resolved.x, from.y + delta.y, from.z + resolved.z);
                let descending = flight.velocity.y <= 0.;
                let hit = game.leap_landing(leader, from, to, &mut flight.platform, descending);
                if !descending {
                    flight.last_ascending = to;
                } else if Vec3::sub(&to, &flight.last_ascending).norm() > FALL_LIMIT {
                    self.phase = Phase::Failed;
                    game.queue_movement_event("danger");
                    return LeapStep::Fall(to);
                } else if let Some(hit) = hit {
                    self.phase = Phase::Landing;
                    return LeapStep::Land(hit);
                }
                return LeapStep::Airborne(to);
            }
            Phase::Landing if animation_done() => self.phase = Phase::Grounded,
            Phase::Landing | Phase::Failed => return LeapStep::Hold,
            Phase::Grounded => {}
        }

        if !self.override_enabled && !game.leap_zone_contact(leader) {
            self.cancel_preview();
            return LeapStep::Walk;
        }
        if held {
            let charge = self.charge.get_or_insert(0.);
            let (range, _) = charge_tier(*charge);
            self.preview_ground = if facing.norm2() > 0. {
                game.leap_preview_ground(Vec3::add(&from, &Vec3::scalar_mul(range, &facing)))
            } else {
                None
            };
            *charge += CHARGE_SPEED * dt;
            if *charge > 1. {
                *charge = 0.;
            }
        } else if let Some(charge) = self.charge.take() {
            self.preview_ground = None;
            let (range, height) = charge_tier(charge);
            if facing.norm2() == 0. {
                return LeapStep::Walk;
            }
            self.origin = Some(from);
            let platform = game.leap_start_support(leader);
            let end = Vec3::add(&from, &Vec3::scalar_mul(range, &facing));
            let walls = game.leap_needs_walls(platform.as_ref(), end, height);
            self.phase = Phase::Flying(Flight::new(from, facing, range, height, walls, platform));
            return LeapStep::Takeoff;
        }
        LeapStep::Walk
    }
}

impl Flight {
    fn new(
        origin: Vec3,
        facing: Vec3,
        range: f32,
        height: f32,
        walls: bool,
        platform: Option<ComRc<IEntity>>,
    ) -> Self {
        let rise_velocity = (2. * GRAVITY * (height * 4.)).sqrt();
        let speed = range * GRAVITY / (2. * rise_velocity);
        Self {
            velocity: Vec3::new(speed * facing.x, rise_velocity, speed * facing.z),
            last_ascending: origin,
            range,
            walls,
            platform,
        }
    }

    fn advance(&mut self, dt: f32) -> Vec3 {
        let delta = Vec3::scalar_mul(dt, &self.velocity);
        self.velocity.y -= GRAVITY * dt;
        delta
    }
}

fn charge_tier(charge: f32) -> (f32, f32) {
    if charge > 0.8 && charge < 1. {
        (240., 20.)
    } else if charge > 0.5 && charge < 0.8 {
        (160., 15.)
    } else {
        (100., 15.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retail_charge_boundaries_are_strict() {
        for boundary in [0., 0.5, 0.8, 1.] {
            assert_eq!(charge_tier(boundary), (100., 15.));
        }
        assert_eq!(charge_tier(0.50001), (160., 15.));
        assert_eq!(charge_tier(0.80001), (240., 20.));
    }

    #[test]
    fn retail_leap_advances_with_old_velocity_before_gravity() {
        let mut flight = Flight::new(
            Vec3::new(0., 0., 0.),
            Vec3::new(1., 0., 0.),
            100.,
            15.,
            false,
            None,
        );
        let first = flight.advance(0.05);
        assert!((first.x - 5.53399).abs() < 0.00001);
        assert!((first.y - 13.28157).abs() < 0.00001);
        let second = flight.advance(0.05);
        assert!((first.y - second.y - 588. * 0.05 * 0.05).abs() < 0.00001);
    }

    #[test]
    fn unsupported_leap_queues_danger_once_and_reset_preserves_override() {
        let context = Pal4GameContext::create(radiance::scene::CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        let origin = Vec3::new(0., 20., 0.);
        let facing = Vec3::new(1., 0., 0.);
        let mut leap = Leap {
            override_enabled: true,
            ..Leap::default()
        };
        assert!(matches!(
            leap.step(game, 0, origin, facing, 0.05, true, || false),
            LeapStep::Walk
        ));
        assert!(matches!(
            leap.step(game, 0, origin, facing, 0.05, false, || false),
            LeapStep::Takeoff
        ));
        let mut from = origin;
        let mut fell = false;
        for _ in 0..100 {
            match leap.step(game, 0, from, facing, 0.05, false, || false) {
                LeapStep::Airborne(to) => from = to,
                LeapStep::Fall(to) => {
                    from = to;
                    fell = true;
                    break;
                }
                _ => panic!("missing airborne progression"),
            }
        }
        assert!(fell);
        assert_eq!(game.take_pending_events(), ["danger"]);
        assert!(matches!(
            leap.step(game, 0, from, facing, 0.05, false, || false),
            LeapStep::Hold
        ));
        assert!(game.take_pending_events().is_empty());
        assert_eq!(leap.reset().unwrap().y, origin.y);
        assert!(leap.override_enabled);
        assert!(!leap.in_flight());
    }
}
