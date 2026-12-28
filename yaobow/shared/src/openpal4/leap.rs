use std::time::{Duration, Instant};

use crosscom::ComRc;
use radiance::{comdef::IEntity, math::Vec3};

use super::game_context::Pal4GameContext;

const GRAVITY: f32 = 588.;
const CHARGE_SPEED: f32 = 0.4;
const FALL_LIMIT: f32 = 600.;
const RELEASE_WINDOW: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LeapInput {
    Idle,
    Held,
    Release,
}

#[derive(Clone, Copy, Default)]
pub(super) struct SpacePulse {
    held: bool,
    released_at: Option<Instant>,
}

impl SpacePulse {
    pub fn sample(&mut self, held: bool, now: Instant) -> LeapInput {
        let was_held = std::mem::replace(&mut self.held, held);
        if held {
            self.released_at = None;
            LeapInput::Held
        } else {
            if was_held {
                self.released_at = Some(now);
            }
            if self
                .released_at
                .is_some_and(|at| now - at <= RELEASE_WINDOW)
            {
                LeapInput::Release
            } else {
                self.released_at = None;
                LeapInput::Idle
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Leap {
    pub override_enabled: bool,
    origin: Option<Vec3>,
    charge: Option<f32>,
    prepared_charge: Option<f32>,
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

pub(super) enum LeapFrame {
    Skip,
    Hold,
    Fly,
    Grounded(GroundLeap),
    FinishLanding(GroundLeap),
}

pub(super) enum GroundLeap {
    OutsideZone,
    Preview(LeapInput),
    EndPreview,
    Takeoff(f32),
}

impl Leap {
    pub fn hud_preview(&self) -> (bool, Option<f32>) {
        (matches!(self.phase, Phase::Grounded), self.charge)
    }

    pub fn in_flight(&self) -> bool {
        matches!(self.phase, Phase::Flying(_) | Phase::Failed)
    }

    pub(super) fn owns_movement(&self) -> bool {
        !matches!(self.phase, Phase::Grounded)
    }

    pub fn preview_ground(&self) -> Option<Vec3> {
        self.preview_ground
    }

    pub fn reset(&mut self) {
        self.cancel_preview();
        self.phase = Phase::Grounded;
    }

    pub fn cancel_preview(&mut self) {
        self.prepared_charge = None;
        self.hide_preview();
    }

    pub(super) fn hide_preview(&mut self) {
        self.charge = None;
        self.preview_ground = None;
    }

    pub fn select_frame(
        &mut self,
        game: &Pal4GameContext,
        leader: usize,
        has_facing: bool,
        dt: f32,
        input: LeapInput,
        animation_done: impl FnOnce() -> bool,
    ) -> LeapFrame {
        if game.take_leap_preview_hide(leader) {
            self.hide_preview();
        }
        self.decide_frame(
            self.override_enabled || game.leap_zone_contact(leader),
            has_facing,
            dt,
            input,
            animation_done,
        )
    }

    fn decide_frame(
        &self,
        admitted: bool,
        has_facing: bool,
        dt: f32,
        input: LeapInput,
        animation_done: impl FnOnce() -> bool,
    ) -> LeapFrame {
        if !dt.is_finite() || dt <= 0. {
            return if matches!(self.phase, Phase::Grounded) {
                LeapFrame::Skip
            } else {
                LeapFrame::Hold
            };
        }
        let landed = match self.phase {
            Phase::Flying(_) => return LeapFrame::Fly,
            Phase::Landing if animation_done() => true,
            Phase::Landing | Phase::Failed => return LeapFrame::Hold,
            Phase::Grounded => false,
        };
        let ground = if !admitted {
            GroundLeap::OutsideZone
        } else if input == LeapInput::Release
            && let Some(charge) = self.charge.or(self.prepared_charge)
        {
            if has_facing {
                GroundLeap::Takeoff(charge)
            } else {
                GroundLeap::EndPreview
            }
        } else {
            GroundLeap::Preview(input)
        };
        if landed {
            // This frame began with an existing leap owner, even if execution resumes walking.
            LeapFrame::FinishLanding(ground)
        } else {
            LeapFrame::Grounded(ground)
        }
    }

    pub fn advance_frame(
        &mut self,
        game: &Pal4GameContext,
        leader: usize,
        from: Vec3,
        facing: Vec3,
        flight_center: Option<Vec3>,
        dt: f32,
        frame: LeapFrame,
    ) -> LeapStep {
        let ground = match frame {
            LeapFrame::Skip => return LeapStep::Walk,
            LeapFrame::Hold => return LeapStep::Hold,
            LeapFrame::Fly => {
                let Phase::Flying(flight) = &mut self.phase else {
                    unreachable!("only a flying leap can select flight integration");
                };
                let origin = self.origin.unwrap_or(from);
                let delta = flight.advance(dt);
                flight.walls |= (from.x - origin.x).hypot(from.z - origin.z) > flight.range;
                let floating_support = flight
                    .platform
                    .as_ref()
                    .is_some_and(|platform| platform.enabled() && platform.visible());
                let resolved = game.resolve_flight_step(
                    leader,
                    flight_center,
                    delta,
                    flight.walls,
                    floating_support,
                );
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
            LeapFrame::Grounded(ground) => ground,
            LeapFrame::FinishLanding(ground) => {
                self.phase = Phase::Grounded;
                ground
            }
        };
        match ground {
            GroundLeap::OutsideZone => {
                self.hide_preview();
                return LeapStep::Walk;
            }
            GroundLeap::EndPreview => {
                self.cancel_preview();
                return LeapStep::Walk;
            }
            GroundLeap::Takeoff(charge) => {
                self.cancel_preview();
                self.origin = Some(from);
                game.record_leap_launch(from);
                let (range, height) = charge_tier(charge);
                let platform = game.leap_start_support(leader);
                let end = Vec3::add(&from, &Vec3::scalar_mul(range, &facing));
                let walls = game.leap_needs_walls(platform.is_some(), end, height);
                self.phase =
                    Phase::Flying(Flight::new(from, facing, range, height, walls, platform));
                return LeapStep::Takeoff;
            }
            GroundLeap::Preview(input) => {
                if let Some(charge) = self.charge {
                    self.prepared_charge = Some(charge);
                }
                if input == LeapInput::Held {
                    let charge = self.charge.get_or_insert(0.);
                    let prepared = *self.prepared_charge.get_or_insert(*charge);
                    let (range, _) = charge_tier(prepared);
                    self.preview_ground = if facing.norm2() > 0. {
                        game.leap_preview_ground(Vec3::add(
                            &from,
                            &Vec3::scalar_mul(range, &facing),
                        ))
                    } else {
                        None
                    };
                }
            }
        }
        if let Some(charge) = &mut self.charge {
            *charge += CHARGE_SPEED * dt;
            if *charge > 1. {
                *charge = 0.;
            }
        }
        LeapStep::Walk
    }

    #[cfg(test)]
    pub fn step(
        &mut self,
        game: &Pal4GameContext,
        leader: usize,
        from: Vec3,
        facing: Vec3,
        flight_center: Option<Vec3>,
        dt: f32,
        input: LeapInput,
        animation_done: impl FnOnce() -> bool,
    ) -> LeapStep {
        let frame = self.select_frame(
            game,
            leader,
            facing.norm2() != 0.,
            dt,
            input,
            animation_done,
        );
        self.advance_frame(game, leader, from, facing, flight_center, dt, frame)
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
    fn release_pulse_survives_exactly_through_one_hundred_milliseconds() {
        let mut pulse = SpacePulse::default();
        let start = Instant::now();
        let up = start + Duration::from_millis(30);
        assert_eq!(pulse.sample(false, start), LeapInput::Idle);
        assert_eq!(pulse.sample(true, start), LeapInput::Held);
        assert_eq!(pulse.sample(false, up), LeapInput::Release);
        assert_eq!(
            pulse.sample(false, up + Duration::from_millis(100)),
            LeapInput::Release
        );
        assert_eq!(
            pulse.sample(false, up + Duration::from_millis(101)),
            LeapInput::Idle
        );
    }

    #[test]
    fn a_paused_actor_can_only_launch_while_the_release_pulse_is_retained() {
        let context = Pal4GameContext::create(radiance::scene::CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        let origin = Vec3::new(0., 20., 0.);
        let facing = Vec3::new(1., 0., 0.);
        for (delay, launched) in [(100, true), (101, false)] {
            let mut pulse = SpacePulse::default();
            let mut leap = Leap {
                override_enabled: true,
                ..Leap::default()
            };
            let start = Instant::now();
            let up = start + Duration::from_millis(20);
            leap.step(
                game,
                0,
                origin,
                facing,
                None,
                0.05,
                pulse.sample(true, start),
                || false,
            );
            leap.step(
                game,
                0,
                origin,
                facing,
                None,
                0.,
                pulse.sample(false, up),
                || false,
            );
            let input = pulse.sample(false, up + Duration::from_millis(delay));
            let step = leap.step(game, 0, origin, facing, None, 0.05, input, || false);
            assert_eq!(matches!(step, LeapStep::Takeoff), launched, "{delay}ms");
        }
    }

    #[test]
    fn leaving_jump_volume_hides_preview_but_keeps_release_armed() {
        use crate::openpal4::game_context::MovementEvfKind;

        let context = Pal4GameContext::create(radiance::scene::CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        game.attach_movement_evf(
            0,
            MovementEvfKind::LeapZone,
            vec![
                Vec3::new(0., -10., -100.),
                Vec3::new(0., 100., -100.),
                Vec3::new(0., 100., 100.),
                Vec3::new(0., -10., 100.),
            ],
            vec![0, 1, 2, 0, 2, 3],
        );
        let inside = Vec3::new(-8., 0., 0.);
        let outside = Vec3::new(-50., 0., 0.);
        let zero = Vec3::new(0., 0., 0.);
        let forward = Vec3::new(0., 0., 1.);
        let mut leap = Leap::default();
        game.resolve_movement_step(0, inside, zero);
        leap.step(
            game,
            0,
            inside,
            forward,
            None,
            2.25,
            LeapInput::Held,
            || false,
        );
        leap.step(
            game,
            0,
            inside,
            forward,
            None,
            0.05,
            LeapInput::Held,
            || false,
        );
        assert!(leap.hud_preview().1.is_some());

        game.resolve_movement_step(0, outside, zero);
        assert!(matches!(
            leap.step(
                game,
                0,
                outside,
                forward,
                None,
                0.05,
                LeapInput::Release,
                || false
            ),
            LeapStep::Walk
        ));
        assert!(leap.hud_preview().1.is_none());
        game.resolve_movement_step(0, inside, zero);
        assert!(matches!(
            leap.step(
                game,
                0,
                inside,
                forward,
                None,
                0.05,
                LeapInput::Release,
                || false
            ),
            LeapStep::Takeoff
        ));
        assert!(matches!(
            leap.phase,
            Phase::Flying(Flight { range: 240., .. })
        ));
    }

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
    fn completed_landing_is_selected_as_an_existing_leap_before_walk_fallthrough() {
        let context = Pal4GameContext::create(radiance::scene::CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        let mut leap = Leap {
            phase: Phase::Landing,
            ..Leap::default()
        };
        let held = leap.select_frame(game, 0, true, 0., LeapInput::Idle, || {
            panic!("a stopped field clock must not retire the landing")
        });
        assert!(matches!(held, LeapFrame::Hold));
        let selected = leap.select_frame(game, 0, true, 0.05, LeapInput::Idle, || true);
        assert!(matches!(
            selected,
            LeapFrame::FinishLanding(GroundLeap::OutsideZone)
        ));
        assert!(matches!(leap.phase, Phase::Landing));
        assert!(leap.owns_movement());
        assert!(matches!(
            leap.advance_frame(game, 0, Vec3::new_zeros(), Vec3::EAST, None, 0.05, selected),
            LeapStep::Walk
        ));
        assert!(!leap.owns_movement());
        assert!(matches!(
            leap.select_frame(game, 0, true, 0.05, LeapInput::Idle, || false),
            LeapFrame::Grounded(GroundLeap::OutsideZone)
        ));
    }

    #[test]
    fn takeoff_selection_requires_zone_charge_and_facing_without_starting_motion() {
        let context = Pal4GameContext::create(radiance::scene::CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        let mut leap = Leap {
            prepared_charge: Some(0.5),
            ..Leap::default()
        };
        assert!(matches!(
            leap.select_frame(game, 0, true, 0.05, LeapInput::Release, || false),
            LeapFrame::Grounded(GroundLeap::OutsideZone)
        ));
        leap.override_enabled = true;
        assert!(matches!(
            leap.select_frame(game, 0, false, 0.05, LeapInput::Release, || false),
            LeapFrame::Grounded(GroundLeap::EndPreview)
        ));
        let frame = leap.select_frame(game, 0, true, 0.05, LeapInput::Release, || false);
        assert!(matches!(
            frame,
            LeapFrame::Grounded(GroundLeap::Takeoff(0.5))
        ));
        assert!(matches!(leap.phase, Phase::Grounded) && leap.origin.is_none());
        assert!(matches!(
            leap.advance_frame(game, 0, Vec3::new_zeros(), Vec3::EAST, None, 0.05, frame),
            LeapStep::Takeoff
        ));
        assert!(leap.in_flight());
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
            leap.step(game, 0, origin, facing, None, 0.05, LeapInput::Held, || {
                false
            }),
            LeapStep::Walk
        ));
        assert!(matches!(
            leap.step(
                game,
                0,
                origin,
                facing,
                None,
                0.05,
                LeapInput::Release,
                || false
            ),
            LeapStep::Takeoff
        ));
        let mut from = origin;
        let mut fell = false;
        for _ in 0..100 {
            match leap.step(game, 0, from, facing, None, 0.05, LeapInput::Idle, || false) {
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
            leap.step(game, 0, from, facing, None, 0.05, LeapInput::Idle, || false),
            LeapStep::Hold
        ));
        assert!(game.take_pending_events().is_empty());
        leap.reset();
        assert!(leap.override_enabled);
        assert!(!leap.in_flight());
    }

    #[test]
    fn leap_reset_uses_the_last_launch_across_field_rebinds() {
        let context = Pal4GameContext::create(radiance::scene::CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        let launch = |slot: usize, origin: Vec3| {
            assert!(matches!(
                game.leaps[slot].borrow_mut().advance_frame(
                    game,
                    slot,
                    origin,
                    Vec3::EAST,
                    None,
                    0.05,
                    LeapFrame::Grounded(GroundLeap::Takeoff(0.5)),
                ),
                LeapStep::Takeoff
            ));
        };
        let reset = || {
            game.reset_bound_leap()
                .map(|(slot, origin)| (slot, origin.x, origin.y, origin.z))
        };

        assert_eq!(reset(), None);
        launch(0, Vec3::new(10., 20., 30.));
        game.set_current_leader(1);
        assert_eq!(reset(), Some((1, 10., 20., 30.)));
        assert_eq!(reset(), Some((1, 10., 20., 30.)));
        assert!(game.leap_in_flight(0));

        launch(1, Vec3::new(-40., 50., 60.));
        let first_flight_origin = game.leaps[0].borrow().origin.unwrap();
        assert_eq!(
            (
                first_flight_origin.x,
                first_flight_origin.y,
                first_flight_origin.z
            ),
            (10., 20., 30.)
        );
        game.set_current_leader(4);
        assert_eq!(reset(), None);
        assert!(game.leap_in_flight(0));
        assert!(game.leap_in_flight(1));
        game.set_current_leader(0);
        assert_eq!(reset(), Some((0, -40., 50., 60.)));
        assert!(!game.leap_in_flight(0));
        assert!(game.leap_in_flight(1));
    }
}
