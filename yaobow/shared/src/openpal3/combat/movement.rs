use anyhow::{Result, bail};
use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt},
    math::Vec3,
};

use crate::openpal3::{comdef::IRoleController, scene::RoleController};

use super::actor_animation::ActorAnimation;

#[derive(Debug, Clone, Copy)]
pub struct TravelSound {
    pub name: &'static str,
    pub looping: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct TravelStep {
    pub position: Vec3,
    pub yaw_degrees: Option<f32>,
    pub finished: bool,
    pub start_animation: bool,
    pub start_sound: Option<TravelSound>,
    pub stop_sound: Option<&'static str>,
    pub footstep_volume: Option<f32>,
}

impl TravelStep {
    pub fn play_audio(
        &self,
        state: &mut crate::openpal3::states::global_state::GlobalState,
    ) -> std::io::Result<()> {
        if let Some(sound) = self.start_sound {
            state.play_combat_sound_with_looping(sound.name, sound.looping)?;
        }
        if let Some(name) = self.stop_sound {
            state.stop_combat_sound(name);
        }
        // footstep_volume belongs to the actor's separate walking/weapon
        // voices; applying it to we011/we011b would mute the wrong sound.
        Ok(())
    }
}

fn length(vector: Vec3) -> f64 {
    (f64::from(vector.x).powi(2) + f64::from(vector.y).powi(2) + f64::from(vector.z).powi(2)).sqrt()
}

fn normalize(vector: Vec3) -> Vec3 {
    let length = length(vector);
    if length < f64::from(0.005f32) {
        // Original gbVec3D::Normalize returns UP for a degenerate vector.
        return Vec3::new(0., 1., 0.);
    }
    Vec3::new(
        (f64::from(vector.x) / length) as f32,
        (f64::from(vector.y) / length) as f32,
        (f64::from(vector.z) / length) as f32,
    )
}

fn finite(vector: Vec3) -> bool {
    vector.x.is_finite() && vector.y.is_finite() && vector.z.is_finite()
}

fn reflected(vector: Vec3) -> Vec3 {
    Vec3::new(-vector.x, vector.y, -vector.z)
}

fn heading(direction: Vec3) -> f32 {
    let angle = f64::from(direction.z).acos();
    let angle = if direction.x < 0. {
        f64::from(std::f32::consts::TAU) - angle
    } else {
        angle
    };
    (angle * f64::from(57.295780181884766f32)) as f32
}

/// Single-target branch of native 0x503020: target rest position, source
/// current position, and the two contact radii from native 0x50a520.
pub fn attack_contact_point(
    source: Vec3,
    target_rest: Vec3,
    source_radius: f32,
    target_radius: f32,
    doubled: bool,
) -> Result<Vec3> {
    if !finite(source)
        || !finite(target_rest)
        || !source_radius.is_finite()
        || !target_radius.is_finite()
    {
        bail!("Invalid attack contact geometry");
    }
    let direction = normalize(Vec3::sub(&source, &target_rest));
    let clearance = f64::from(source_radius) + f64::from(target_radius);
    let offset: [f32; 3] = [direction.x, direction.y, direction.z].map(|value| {
        let offset = (f64::from(value) * clearance) as f32;
        if doubled { offset + offset } else { offset }
    });
    let result = Vec3::new(
        target_rest.x + offset[0],
        target_rest.y + offset[1],
        target_rest.z + offset[2],
    );
    if !finite(result) {
        bail!("Invalid attack contact point");
    }
    Ok(result)
}

/// Standard native 0x50bcd0 travel, shared by approach and return tasks.
/// Other party/monster travel callbacks must not be substituted with this.
pub struct StandardTravel {
    slot: usize,
    position: Vec3,
    destination: Vec3,
    velocity: Option<Vec3>,
    yaw: Option<f32>,
    initialized: bool,
    finished: bool,
}

impl StandardTravel {
    pub fn new(slot: usize, position: Vec3, destination: Vec3) -> Result<Self> {
        if slot >= 11 || !finite(position) || !finite(destination) {
            bail!("Invalid standard travel actor or coordinates");
        }
        Ok(Self {
            slot,
            position: reflected(position),
            destination: reflected(destination),
            velocity: None,
            yaw: None,
            initialized: false,
            finished: false,
        })
    }

    fn sound(&self) -> Option<&'static str> {
        match self.slot {
            0 => Some("we011"),
            4 => Some("we011b"),
            _ => None,
        }
    }

    fn needs_animation(&self) -> bool {
        !self.initialized && length(Vec3::sub(&self.destination, &self.position)) >= 2.
    }

    pub fn advance(&mut self, delta_sec: f64, enabled: bool) -> Result<TravelStep> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid standard travel delta");
        }
        let mut step = TravelStep {
            position: reflected(self.position),
            yaw_degrees: self.yaw,
            finished: self.finished,
            start_animation: false,
            start_sound: None,
            stop_sound: None,
            footstep_volume: None,
        };
        if self.finished {
            return Ok(step);
        }
        if !self.initialized {
            self.initialized = true;
            let remaining = Vec3::sub(&self.destination, &self.position);
            if length(remaining) < 2. {
                self.position = self.destination;
                self.finished = true;
                step.position = reflected(self.position);
                step.finished = true;
                return Ok(step);
            }
            let direction = normalize(remaining);
            self.velocity = Some(Vec3::new(
                direction.x * 380.,
                direction.y * 380.,
                direction.z * 380.,
            ));
            self.yaw = Some(heading(direction));
            step.start_animation = true;
            step.footstep_volume = (self.slot < 5).then_some(0.01);
            step.start_sound = self.sound().map(|name| TravelSound {
                name,
                looping: self.destination.x < -700. && self.destination.z < -700.,
            });
        }
        let velocity = self.velocity.unwrap();
        // Native X/Y steps are stored as f32 before addition; Z stays in x87.
        let dx = (f64::from(velocity.x) * delta_sec) as f32;
        let dy = (f64::from(velocity.y) * delta_sec) as f32;
        let position = Vec3::new(
            self.position.x + dx,
            self.position.y + dy,
            (f64::from(self.position.z) + f64::from(velocity.z) * delta_sec) as f32,
        );
        if !finite(position) {
            bail!("Invalid standard travel step");
        }
        self.position = position;
        let remaining = Vec3::sub(&self.destination, &self.position);
        let close = length(remaining) < 2.;
        // Original compares degree-valued headings with this radian-valued
        // constant. Preserve the native threshold rather than correcting it.
        let overshot = !close
            && (f64::from(heading(normalize(remaining))) - f64::from(self.yaw.unwrap())).abs()
                >= f64::from(std::f32::consts::FRAC_PI_2);
        if close || overshot {
            self.position = self.destination;
            self.finished = true;
        } else if !enabled {
            // Native present/enabled predicate, not an HP or distance test.
            self.finished = true;
        }
        if self.finished {
            step.stop_sound = self.sound();
        }
        step.position = reflected(self.position);
        step.yaw_degrees = self.yaw;
        step.finished = self.finished;
        Ok(step)
    }
}

pub struct ActorTravel {
    entity: ComRc<IEntity>,
    controller: ComRc<IRoleController>,
    playback_id: u64,
    animation: Option<ActorAnimation>,
    clip: &'static str,
    motion: StandardTravel,
}

impl ActorTravel {
    pub fn new(
        entity: ComRc<IEntity>,
        slot: usize,
        enemy_role: Option<u32>,
        destination: Vec3,
    ) -> Result<Self> {
        let clip = match slot {
            0 | 4 => "z03",
            5..=10 if enemy_role.is_some() && !matches!(enemy_role, Some(720 | 738 | 739)) => "z3",
            _ => bail!("Unsupported actor travel callback"),
        };
        let controller = RoleController::get_role_controller(entity.clone())
            .ok_or_else(|| anyhow::anyhow!("Missing travel role controller"))?;
        let role = controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Travel requires a battle-owned active role");
        }
        let position = entity.transform().borrow().position();
        let motion = StandardTravel::new(slot, position, destination)?;
        let playback_id = role.playback_id();
        Ok(Self {
            entity,
            controller,
            playback_id,
            animation: None,
            clip,
            motion,
        })
    }

    pub fn advance(&mut self, delta_sec: f64, enabled: bool) -> Result<TravelStep> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid actor travel delta");
        }
        let role = self.controller.inner::<RoleController>();
        if let Some(animation) = &mut self.animation {
            animation
                .poll()
                .map_err(|error| anyhow::anyhow!("Invalidated travel: {error:?}"))?;
        } else if !role.is_active() || role.playback_id() != self.playback_id {
            bail!("Invalidated travel source");
        }
        if self.motion.needs_animation() {
            self.animation = Some(
                ActorAnimation::start_loop(self.controller.clone(), self.clip)
                    .map_err(|error| anyhow::anyhow!("Cannot start travel animation: {error:?}"))?,
            );
        }
        let step = self.motion.advance(delta_sec, enabled)?;
        let transform = self.entity.transform();
        let mut transform = transform.borrow_mut();
        if let Some(yaw) = step.yaw_degrees {
            apply_heading(&mut transform, yaw);
        }
        transform.set_position(&step.position);
        Ok(step)
    }

    pub(crate) fn reinitialize(&mut self) -> Result<()> {
        let role = self.controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Invalidated travel reinitialization");
        }
        self.animation = None;
        self.motion = StandardTravel::new(
            self.motion.slot,
            self.entity.transform().borrow().position(),
            reflected(self.motion.destination),
        )?;
        self.playback_id = role.playback_id();
        Ok(())
    }

    /// Native 0x50e0d0 restores the captured rest yaw and selected idle pose.
    /// The return-facing task finishes immediately; the idle loop need not end.
    pub fn restore_rest_pose(
        &mut self,
        yaw_degrees: f32,
        clip: &'static str,
    ) -> Result<ActorAnimation> {
        if !self.motion.finished
            || !yaw_degrees.is_finite()
            || length(Vec3::sub(&self.motion.position, &self.motion.destination)) != 0.
        {
            bail!("Cannot restore rest pose before arrival");
        }
        if let Some(animation) = &mut self.animation {
            animation
                .poll()
                .map_err(|error| anyhow::anyhow!("Invalidated return: {error:?}"))?;
        } else {
            let role = self.controller.inner::<RoleController>();
            if !role.is_active() || role.playback_id() != self.playback_id {
                bail!("Invalidated return source");
            }
        }
        let animation = ActorAnimation::start_loop(self.controller.clone(), clip)
            .map_err(|error| anyhow::anyhow!("Cannot restore rest animation: {error:?}"))?;
        let transform = self.entity.transform();
        apply_heading(&mut transform.borrow_mut(), yaw_degrees);
        Ok(animation)
    }
}

pub(super) fn apply_heading(transform: &mut radiance::math::Transform, yaw_degrees: f32) {
    let current = transform.matrix()[0][2].atan2(transform.matrix()[2][2]);
    let difference = (yaw_degrees.to_radians() - current + std::f32::consts::PI)
        .rem_euclid(std::f32::consts::TAU)
        - std::f32::consts::PI;
    let position = transform.position();
    transform
        .rotate_axis_angle(&Vec3::UP, difference)
        .set_position(&position);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movement_closes_on_native_distance_or_overshoot_and_does_not_teleport_disabled_sources() {
        let source = Vec3::new(0., 0., 0.);
        let destination = Vec3::new(100., 0., 0.);
        let mut travel = StandardTravel::new(0, source, destination).unwrap();
        let first = travel.advance(0., true).unwrap();
        assert!(first.start_animation && !first.finished);
        assert_eq!(first.footstep_volume, Some(0.01));
        let step = travel.advance(1., true).unwrap();
        assert!(step.finished);
        assert_eq!(step.position.x, 100.);
        assert_eq!(step.stop_sound, Some("we011"));
        let held = travel.advance(1., true).unwrap();
        assert_eq!(held.position.x, step.position.x);
        assert!(held.start_sound.is_none() && held.stop_sound.is_none());

        let mut disabled = StandardTravel::new(5, source, destination).unwrap();
        let step = disabled.advance(0.1, false).unwrap();
        assert!(step.finished);
        assert_eq!(step.position.x, 38.);
        assert!(step.stop_sound.is_none());
        let mut close = StandardTravel::new(0, source, Vec3::new(1., 0., 0.)).unwrap();
        let step = close.advance(0., false).unwrap();
        assert!(step.finished && !step.start_animation);
        assert_eq!(step.position.x, 1.);
        assert!(step.start_sound.is_none());
    }

    #[test]
    fn contact_point_uses_target_rest_position_and_native_degenerate_direction() {
        let target = Vec3::new(100., 0., 0.);
        let point = attack_contact_point(Vec3::new(0., 0., 0.), target, 10., 20., false).unwrap();
        assert_eq!((point.x, point.y, point.z), (70., 0., 0.));
        let doubled = attack_contact_point(Vec3::new(0., 0., 0.), target, 10., 20., true).unwrap();
        assert_eq!(doubled.x, 40.);
        let coincident = attack_contact_point(target, target, 10., 20., false).unwrap();
        assert_eq!((coincident.x, coincident.y, coincident.z), (100., 30., 0.));
        assert!(attack_contact_point(target, target, f32::NAN, 20., false).is_err());
    }

    #[test]
    #[ignore = "requires PAL3_TRAVEL_ORACLE from original executable"]
    fn standard_travel_matches_native_position_yaw_animation_and_audio_frames() {
        let data: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_TRAVEL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut count = 0;
        for case in data["cases"].as_array().unwrap() {
            let vec = |key: &str| {
                reflected(Vec3::new(
                    case[key][0].as_f64().unwrap() as f32,
                    case[key][1].as_f64().unwrap() as f32,
                    case[key][2].as_f64().unwrap() as f32,
                ))
            };
            let slot = case["slot"].as_u64().unwrap() as usize;
            let mut travel = StandardTravel::new(slot, vec("start"), vec("target")).unwrap();
            for frame in case["frames"].as_array().unwrap() {
                let step = travel
                    .advance(
                        frame["delta"].as_f64().unwrap(),
                        frame["enabled"].as_bool().unwrap(),
                    )
                    .unwrap();
                assert_eq!(
                    step.finished,
                    frame["done"].as_bool().unwrap(),
                    "frame {count}"
                );
                let position = reflected(step.position);
                for (i, value) in [position.x, position.y, position.z].into_iter().enumerate() {
                    let expected = frame["position"][i].as_f64().unwrap() as f32;
                    assert!(
                        (value - expected).abs() < 0.0002,
                        "frame {count} coordinate {i}: {value} != {expected}"
                    );
                }
                let yaw = frame["yaw"].as_f64().unwrap() as f32;
                assert!(
                    (step.yaw_degrees.unwrap_or(0.) - yaw).abs() < 0.0002,
                    "frame {count} yaw"
                );
                let mut events = vec![];
                if step.start_animation {
                    events.push(serde_json::json!([
                        "animation",
                        if slot < 5 { 31 } else { 52 }
                    ]));
                }
                if let Some(volume) = step.footstep_volume {
                    events.push(serde_json::json!(["footstep", f64::from(volume)]));
                }
                if let Some(sound) = step.start_sound {
                    events.push(serde_json::json!(["play", sound.name, sound.looping]));
                }
                if let Some(sound) = step.stop_sound {
                    events.push(serde_json::json!(["stop", sound]));
                }
                assert_eq!(
                    serde_json::Value::Array(events),
                    frame["events"],
                    "frame {count} events"
                );
                count += 1;
            }
        }
        assert!(count > 0);
        for contact in data["contacts"].as_array().unwrap() {
            let vector = |key: &str| {
                reflected(Vec3::new(
                    contact[key][0].as_f64().unwrap() as f32,
                    contact[key][1].as_f64().unwrap() as f32,
                    contact[key][2].as_f64().unwrap() as f32,
                ))
            };
            let result = reflected(
                attack_contact_point(
                    vector("start"),
                    vector("target"),
                    contact["radii"][0].as_f64().unwrap() as f32,
                    contact["radii"][1].as_f64().unwrap() as f32,
                    contact["doubled"].as_bool().unwrap(),
                )
                .unwrap(),
            );
            for (index, value) in [result.x, result.y, result.z].into_iter().enumerate() {
                let expected = contact["result"][index].as_f64().unwrap() as f32;
                assert!(
                    (value - expected).abs() < 0.0002,
                    "contact {index}: {value} != {expected}"
                );
            }
        }
    }
}
