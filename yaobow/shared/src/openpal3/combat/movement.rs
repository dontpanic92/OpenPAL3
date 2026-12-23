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

pub(super) fn length(vector: Vec3) -> f64 {
    (f64::from(vector.x).powi(2) + f64::from(vector.y).powi(2) + f64::from(vector.z).powi(2)).sqrt()
}

pub(super) fn normalize(vector: Vec3) -> Vec3 {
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

pub(super) fn finite(vector: Vec3) -> bool {
    vector.x.is_finite() && vector.y.is_finite() && vector.z.is_finite()
}

pub(super) fn reflected(vector: Vec3) -> Vec3 {
    Vec3::new(-vector.x, vector.y, -vector.z)
}

pub(super) fn heading(direction: Vec3) -> f32 {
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
    attack_contact_point_with_bonus(
        source,
        target_rest,
        source_radius,
        target_radius,
        0.,
        doubled,
    )
}

/// Variant of `attack_contact_point` supporting native PAL3A (`0x4f6373..0x4f6499`)
/// per-form/weapon additive clearance bonuses (`+56`, `+80`, `+42`).
pub fn attack_contact_point_with_bonus(
    source: Vec3,
    target_rest: Vec3,
    source_radius: f32,
    target_radius: f32,
    extra_clearance: f32,
    doubled: bool,
) -> Result<Vec3> {
    if !finite(source)
        || !finite(target_rest)
        || !source_radius.is_finite()
        || !target_radius.is_finite()
        || !extra_clearance.is_finite()
    {
        bail!("Invalid attack contact geometry");
    }
    let direction = normalize(Vec3::sub(&source, &target_rest));
    let clearance =
        f64::from(source_radius) + f64::from(target_radius) + f64::from(extra_clearance);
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

/// Standard native 0x50bcd0 (380.0) and fast boss 0x50c320 (570.0 for 738/739)
/// travel, shared by approach and return tasks.
/// Retail PAL3A `0x5014ad`: computes the protector's intercept point in front
/// of the heroine along the heroine->attacker line (`32.0` units), stepped
/// `10.0` units back toward the protector unless already within `4.0` units.
pub fn protect_destination(
    protector_pos: Vec3,
    heroine_rest: Vec3,
    attacker_rest: Vec3,
) -> Result<Vec3> {
    if !finite(protector_pos) || !finite(heroine_rest) || !finite(attacker_rest) {
        bail!("Invalid Protect coordinates");
    }
    let dir = normalize(Vec3::sub(&attacker_rest, &heroine_rest));
    let base = Vec3::new(
        heroine_rest.x + dir.x * 32.,
        heroine_rest.y + dir.y * 32.,
        heroine_rest.z + dir.z * 32.,
    );
    let offset = Vec3::sub(&protector_pos, &base);
    if length(offset) < 4. {
        return Ok(base);
    }
    let step = normalize(offset);
    Ok(Vec3::new(
        base.x + step.x * 10.,
        base.y + step.y * 10.,
        base.z + step.z * 10.,
    ))
}

pub struct StandardTravel {
    slot: usize,
    speed: f32,
    arrival_distance: f64,
    position: Vec3,
    destination: Vec3,
    velocity: Option<Vec3>,
    yaw: Option<f32>,
    initialized: bool,
    finished: bool,
}

impl StandardTravel {
    pub fn new(slot: usize, position: Vec3, destination: Vec3) -> Result<Self> {
        Self::with_speed(slot, position, destination, 380.)
    }

    /// Native PAL3A `0x5014ad` (`0x55e724 = 480.0f`, `0x558760 = 4.0f`): Protect dash.
    pub fn new_protect(slot: usize, position: Vec3, destination: Vec3) -> Result<Self> {
        Self::with_speed_and_arrival(slot, position, destination, 480., 4.)
    }

    pub(super) fn for_lineup(
        slot: usize,
        position: Vec3,
        destination: Vec3,
        game: crate::GameType,
    ) -> Result<Self> {
        // PAL3 0x50cde0 traverses Xue Jian and Zi Xuan's segment in half a second.
        if game == crate::GameType::PAL3 && matches!(slot, 1 | 3) {
            Self::with_speed(
                slot,
                position,
                destination,
                (2. * length(Vec3::sub(&destination, &position))) as f32,
            )
        } else {
            Self::new(slot, position, destination)
        }
    }

    /// Native `0x50c320` (`0x56ffd0 = 570.0f`): fast approach/return travel for bosses `738`/`739`.
    pub fn new_fast(slot: usize, position: Vec3, destination: Vec3) -> Result<Self> {
        Self::with_speed(slot, position, destination, 570.)
    }

    fn with_speed(slot: usize, position: Vec3, destination: Vec3, speed: f32) -> Result<Self> {
        Self::with_speed_and_arrival(slot, position, destination, speed, 2.)
    }

    fn with_speed_and_arrival(
        slot: usize,
        position: Vec3,
        destination: Vec3,
        speed: f32,
        arrival_distance: f64,
    ) -> Result<Self> {
        if slot >= 11 || !finite(position) || !finite(destination) {
            bail!("Invalid standard travel actor or coordinates");
        }
        Ok(Self {
            slot,
            speed,
            arrival_distance,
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
        !self.initialized
            && length(Vec3::sub(&self.destination, &self.position)) >= self.arrival_distance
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
            if length(remaining) < self.arrival_distance {
                self.position = self.destination;
                self.finished = true;
                step.position = reflected(self.position);
                step.finished = true;
                return Ok(step);
            }
            let direction = normalize(remaining);
            self.velocity = Some(Vec3::new(
                direction.x * self.speed,
                direction.y * self.speed,
                direction.z * self.speed,
            ));
            self.yaw = Some(heading(direction));
            step.start_animation = true;
            step.footstep_volume = (self.slot < 5).then_some(0.01);
            step.start_sound = self.sound().map(|name| TravelSound {
                name,
                // Native 0x53e2e0 forwards an AIL loop count: zero repeats,
                // one plays once. The far rest-position branch requests one.
                looping: !(self.destination.x < -700. && self.destination.z < -700.),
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
        let close = length(remaining) < self.arrival_distance;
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

/// Native 0x50cde0: Xue Jian's z03 movement waits for authored flyup/flydown
/// events and snaps to the destination on animation completion.
struct XueJianTravel {
    position: Vec3,
    destination: Vec3,
    velocity: Option<Vec3>,
    yaw: Option<f32>,
    moving: bool,
    finished: bool,
}

impl XueJianTravel {
    fn new(position: Vec3, destination: Vec3) -> Result<Self> {
        if !finite(position) || !finite(destination) {
            bail!("Invalid Xue Jian travel coordinates");
        }
        Ok(Self {
            position: reflected(position),
            destination: reflected(destination),
            velocity: None,
            yaw: None,
            moving: false,
            finished: false,
        })
    }

    fn needs_animation(&self) -> bool {
        self.velocity.is_none() && length(Vec3::sub(&self.destination, &self.position)) >= 2.
    }

    fn advance(
        &mut self,
        delta_sec: f64,
        enabled: bool,
        event: Option<&str>,
        animation_finished: bool,
    ) -> Result<TravelStep> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid Xue Jian travel delta");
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
        if self.velocity.is_none() {
            let remaining = Vec3::sub(&self.destination, &self.position);
            let distance = length(remaining) as f32;
            if distance < 2. {
                self.position = self.destination;
                self.finished = true;
                step.position = reflected(self.position);
                step.finished = true;
                return Ok(step);
            }
            let direction = normalize(remaining);
            self.yaw = Some(heading(direction));
            self.velocity = Some(Vec3::new(
                (f64::from(direction.x) * (f64::from(distance) * 2.)) as f32,
                (f64::from(direction.y) * (f64::from(distance) * 2.)) as f32,
                (f64::from(direction.z) * (f64::from(distance) * 2.)) as f32,
            ));
            step.start_animation = true;
            step.start_sound = Some(TravelSound {
                name: "we012",
                looping: false,
            });
            step.footstep_volume = Some(0.01);
        }
        let remaining = Vec3::sub(&self.destination, &self.position);
        if event == Some("flyup") {
            self.moving = true;
        }
        if self.moving && length(remaining) > 2. {
            let velocity = self.velocity.unwrap();
            let dx = (f64::from(velocity.x) * delta_sec) as f32;
            let dy = (f64::from(velocity.y) * delta_sec) as f32;
            self.position = Vec3::new(
                self.position.x + dx,
                self.position.y + dy,
                (f64::from(self.position.z) + f64::from(velocity.z) * delta_sec) as f32,
            );
            if !finite(self.position) {
                bail!("Invalid Xue Jian travel step");
            }
        }
        if event == Some("flydown") && length(remaining) <= 2. {
            self.moving = false;
        }
        let direction = normalize(remaining);
        if (f64::from(heading(direction)) - f64::from(self.yaw.unwrap())).abs()
            >= f64::from(std::f32::consts::FRAC_PI_2)
        {
            self.position = self.destination;
            self.moving = false;
        }
        if animation_finished || event == Some("over") {
            self.position = self.destination;
            self.finished = true;
        } else if !enabled {
            self.finished = true;
        }
        if self.finished {
            step.stop_sound = Some("we012");
        }
        step.position = reflected(self.position);
        step.yaw_degrees = self.yaw;
        step.finished = self.finished;
        Ok(step)
    }
}

/// Native 0x50d440: Zi Xuan's z03 spin-glide movement waits for authored flyup/flydown
/// events, spins actor yaw at 720 deg/sec while travelling (`0x56ffe0`), plays/stops `we013`,
/// and restores her approach heading on completion (`0x4fe865` -> `0x50e0d0`).
struct ZiXuanTravel {
    position: Vec3,
    destination: Vec3,
    velocity: Option<Vec3>,
    initial_heading: Option<f32>,
    spin_yaw: Option<f32>,
    moving: bool,
    finished: bool,
}

impl ZiXuanTravel {
    fn new(position: Vec3, destination: Vec3) -> Result<Self> {
        if !finite(position) || !finite(destination) {
            bail!("Invalid Zi Xuan travel coordinates");
        }
        Ok(Self {
            position: reflected(position),
            destination: reflected(destination),
            velocity: None,
            initial_heading: None,
            spin_yaw: None,
            moving: false,
            finished: false,
        })
    }

    fn needs_animation(&self) -> bool {
        self.velocity.is_none() && length(Vec3::sub(&self.destination, &self.position)) >= 2.
    }

    fn advance(
        &mut self,
        delta_sec: f64,
        enabled: bool,
        event: Option<&str>,
        animation_finished: bool,
    ) -> Result<TravelStep> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid Zi Xuan travel delta");
        }
        let mut step = TravelStep {
            position: reflected(self.position),
            yaw_degrees: self.spin_yaw,
            finished: self.finished,
            start_animation: false,
            start_sound: None,
            stop_sound: None,
            footstep_volume: None,
        };
        if self.finished {
            return Ok(step);
        }
        if self.velocity.is_none() {
            let remaining = Vec3::sub(&self.destination, &self.position);
            let distance = length(remaining) as f32;
            if distance < 2. {
                self.position = self.destination;
                self.finished = true;
                step.position = reflected(self.position);
                step.finished = true;
                return Ok(step);
            }
            let direction = normalize(remaining);
            let initial = heading(direction);
            self.initial_heading = Some(initial);
            self.spin_yaw = Some(initial);
            self.velocity = Some(Vec3::new(
                (f64::from(direction.x) * (f64::from(distance) * 2.)) as f32,
                (f64::from(direction.y) * (f64::from(distance) * 2.)) as f32,
                (f64::from(direction.z) * (f64::from(distance) * 2.)) as f32,
            ));
            step.start_animation = true;
            step.start_sound = Some(TravelSound {
                name: "we013",
                looping: false,
            });
            step.footstep_volume = Some(0.4);
        }
        let remaining = Vec3::sub(&self.destination, &self.position);
        if event == Some("flyup") {
            self.moving = true;
        }
        if self.moving && length(remaining) > 2. {
            let velocity = self.velocity.unwrap();
            let dx = (f64::from(velocity.x) * delta_sec) as f32;
            let dy = (f64::from(velocity.y) * delta_sec) as f32;
            self.position = Vec3::new(
                self.position.x + dx,
                self.position.y + dy,
                (f64::from(self.position.z) + f64::from(velocity.z) * delta_sec) as f32,
            );
            if !finite(self.position) {
                bail!("Invalid Zi Xuan travel step");
            }
            if let Some(yaw) = self.spin_yaw {
                self.spin_yaw = Some((f64::from(yaw) + 720.0 * delta_sec) as f32);
            }
        }
        if event == Some("flydown") && length(remaining) <= 2. {
            self.moving = false;
        }
        let direction = normalize(remaining);
        if (f64::from(heading(direction)) - f64::from(self.initial_heading.unwrap())).abs()
            >= f64::from(std::f32::consts::FRAC_PI_2)
        {
            self.position = self.destination;
            self.moving = false;
        }
        if animation_finished || event == Some("over") {
            self.position = self.destination;
            self.finished = true;
        } else if !enabled {
            self.finished = true;
        }
        if self.finished {
            step.stop_sound = Some("we013");
            step.yaw_degrees = self.initial_heading;
        } else {
            step.yaw_degrees = self.spin_yaw;
        }
        step.position = reflected(self.position);
        step.finished = self.finished;
        Ok(step)
    }
}

enum TravelMotion {
    Standard(StandardTravel),
    XueJian(XueJianTravel),
    ZiXuan(ZiXuanTravel),
}

impl TravelMotion {
    fn new(
        slot: usize,
        enemy_role: Option<u32>,
        position: Vec3,
        destination: Vec3,
    ) -> Result<Self> {
        Ok(if slot == 1 {
            Self::XueJian(XueJianTravel::new(position, destination)?)
        } else if slot == 3 {
            Self::ZiXuan(ZiXuanTravel::new(position, destination)?)
        } else if slot >= 5 && matches!(enemy_role, Some(738 | 739)) {
            Self::Standard(StandardTravel::new_fast(slot, position, destination)?)
        } else {
            Self::Standard(StandardTravel::new(slot, position, destination)?)
        })
    }

    fn needs_animation(&self) -> bool {
        match self {
            Self::Standard(motion) => motion.needs_animation(),
            Self::XueJian(motion) => motion.needs_animation(),
            Self::ZiXuan(motion) => motion.needs_animation(),
        }
    }

    fn arrived(&self) -> bool {
        let (finished, position, destination) = match self {
            Self::Standard(motion) => (motion.finished, motion.position, motion.destination),
            Self::XueJian(motion) => (motion.finished, motion.position, motion.destination),
            Self::ZiXuan(motion) => (motion.finished, motion.position, motion.destination),
        };
        finished && length(Vec3::sub(&position, &destination)) == 0.
    }
}

pub struct ActorTravel {
    slot: usize,
    enemy_role: Option<u32>,
    destination: Vec3,
    entity: ComRc<IEntity>,
    controller: ComRc<IRoleController>,
    playback_id: u64,
    animation: Option<ActorAnimation>,
    clip: &'static str,
    motion: TravelMotion,
}

impl ActorTravel {
    pub fn new(
        entity: ComRc<IEntity>,
        slot: usize,
        enemy_role: Option<u32>,
        destination: Vec3,
    ) -> Result<Self> {
        Self::new_with_clips(
            entity,
            slot,
            enemy_role,
            destination,
            super::action_clips::CombatActionClips::PAL3,
        )
    }

    pub(crate) fn new_with_clips(
        entity: ComRc<IEntity>,
        slot: usize,
        enemy_role: Option<u32>,
        destination: Vec3,
        clips: super::action_clips::CombatActionClips,
    ) -> Result<Self> {
        let clip = match slot {
            0 | 1 | 2 | 3 | 4 => clips.attack_move,
            5..=10 if enemy_role.is_some() => "z3",
            _ => bail!("Unsupported actor travel callback"),
        };
        let controller = RoleController::get_role_controller(entity.clone())
            .ok_or_else(|| anyhow::anyhow!("Missing travel role controller"))?;
        let role = controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Travel requires a battle-owned active role");
        }
        let position = entity.transform().borrow().position();
        let motion = TravelMotion::new(slot, enemy_role, position, destination)?;
        let playback_id = role.playback_id();
        Ok(Self {
            slot,
            enemy_role,
            destination,
            entity,
            controller,
            playback_id,
            animation: None,
            clip,
            motion,
        })
    }

    pub(crate) fn new_protect(
        entity: ComRc<IEntity>,
        slot: usize,
        destination: Vec3,
        clips: super::action_clips::CombatActionClips,
    ) -> Result<Self> {
        let controller = RoleController::get_role_controller(entity.clone())
            .ok_or_else(|| anyhow::anyhow!("Missing travel role controller"))?;
        let role = controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Travel requires a battle-owned active role");
        }
        let position = entity.transform().borrow().position();
        let motion =
            TravelMotion::Standard(StandardTravel::new_protect(slot, position, destination)?);
        let playback_id = role.playback_id();
        Ok(Self {
            slot,
            enemy_role: None,
            destination,
            entity,
            controller,
            playback_id,
            animation: None,
            clip: clips.attack_move,
            motion,
        })
    }

    pub fn advance(&mut self, delta_sec: f64, enabled: bool) -> Result<TravelStep> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid actor travel delta");
        }
        let role = self.controller.inner::<RoleController>();
        let animation_step = if let Some(animation) = &mut self.animation {
            Some(
                animation
                    .poll()
                    .map_err(|error| anyhow::anyhow!("Invalidated travel: {error:?}"))?,
            )
        } else if !role.is_active() || role.playback_id() != self.playback_id {
            bail!("Invalidated travel source");
        } else {
            None
        };
        if self.motion.needs_animation() {
            self.animation = Some(
                if matches!(self.slot, 1 | 3) {
                    ActorAnimation::start(self.controller.clone(), self.clip)
                } else {
                    ActorAnimation::start_loop(self.controller.clone(), self.clip)
                }
                .map_err(|error| anyhow::anyhow!("Cannot start travel animation: {error:?}"))?,
            );
        }
        let step = match &mut self.motion {
            TravelMotion::Standard(motion) => motion.advance(delta_sec, enabled)?,
            TravelMotion::XueJian(motion) => {
                let mut step = motion.advance(0., enabled, None, false)?;
                if let Some(animation) = &animation_step {
                    for event in &animation.events {
                        let event_step = motion.advance(0., enabled, Some(&event.name), false)?;
                        step.stop_sound = step.stop_sound.or(event_step.stop_sound);
                    }
                }
                let next = motion.advance(
                    delta_sec,
                    enabled,
                    None,
                    animation_step.is_some_and(|animation| animation.finished),
                )?;
                step.position = next.position;
                step.yaw_degrees = next.yaw_degrees;
                step.finished = next.finished;
                step.stop_sound = step.stop_sound.or(next.stop_sound);
                step
            }
            TravelMotion::ZiXuan(motion) => {
                let mut step = motion.advance(0., enabled, None, false)?;
                if let Some(animation) = &animation_step {
                    for event in &animation.events {
                        let event_step = motion.advance(0., enabled, Some(&event.name), false)?;
                        step.stop_sound = step.stop_sound.or(event_step.stop_sound);
                    }
                }
                let next = motion.advance(
                    delta_sec,
                    enabled,
                    None,
                    animation_step.is_some_and(|animation| animation.finished),
                )?;
                step.position = next.position;
                step.yaw_degrees = next.yaw_degrees;
                step.finished = next.finished;
                step.stop_sound = step.stop_sound.or(next.stop_sound);
                step
            }
        };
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
        self.motion = TravelMotion::new(
            self.slot,
            self.enemy_role,
            self.entity.transform().borrow().position(),
            self.destination,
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
        if !self.motion.arrived() || !yaw_degrees.is_finite() {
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
    fn protect_destination_and_dash_match_pal3a_5014ad() {
        let heroine = Vec3::new(0., 0., 0.);
        let attacker = Vec3::new(100., 0., 0.);
        let protector = Vec3::new(32., 0., 50.);
        let dest = protect_destination(protector, heroine, attacker).unwrap();
        assert!((dest.x - 32.).abs() < 1e-4);
        assert!((dest.z - 10.).abs() < 1e-4);

        let close_protector = Vec3::new(33., 0., 1.);
        let snapped = protect_destination(close_protector, heroine, attacker).unwrap();
        assert!((snapped.x - 32.).abs() < 1e-4);
        assert!(snapped.z.abs() < 1e-4);

        let mut dash =
            StandardTravel::new_protect(0, Vec3::new(0., 0., 0.), Vec3::new(480., 0., 0.)).unwrap();
        let half = dash.advance(0.5, true).unwrap();
        assert!(!half.finished);
        assert!((half.position.x - 240.).abs() < 1e-3);
        let done = dash.advance(0.495, true).unwrap();
        assert!(done.finished);
        assert!((done.position.x - 480.).abs() < 1e-3);
    }

    #[test]
    fn native_travel_loop_counts_are_not_looping_booleans() {
        for slot in [0, 4] {
            for (destination, looping) in [
                (Vec3::new(100., 0., 0.), true),
                (Vec3::new(900., 0., 900.), false),
                (Vec3::new(700., 0., 900.), true),
            ] {
                let mut travel =
                    StandardTravel::new(slot, Vec3::new(0., 0., 0.), destination).unwrap();
                let step = travel.advance(0., true).unwrap();
                assert_eq!(step.start_sound.unwrap().looping, looping);
            }
        }
        let mut travel =
            XueJianTravel::new(Vec3::new(0., 0., 0.), Vec3::new(100., 0., 0.)).unwrap();
        assert!(
            !travel
                .advance(0., true, None, false)
                .unwrap()
                .start_sound
                .unwrap()
                .looping
        );
    }

    #[test]
    fn boss_738_and_739_use_native_50c320_fast_570_travel() {
        let mut normal =
            StandardTravel::new(5, Vec3::new(0., 0., 0.), Vec3::new(1000., 0., 0.)).unwrap();
        let mut fast =
            StandardTravel::new_fast(5, Vec3::new(0., 0., 0.), Vec3::new(1000., 0., 0.)).unwrap();
        let normal_step = normal.advance(0.5, true).unwrap();
        let fast_step = fast.advance(0.5, true).unwrap();
        assert!((normal_step.position.x - 190.).abs() < 1e-3);
        assert!((fast_step.position.x - 285.).abs() < 1e-3);
    }

    #[test]
    fn xue_jian_travel_waits_for_flyup_and_completes_only_at_the_authored_end() {
        let mut travel =
            XueJianTravel::new(Vec3::new(0., 0., 0.), Vec3::new(100., 0., 0.)).unwrap();
        let waiting = travel.advance(1., true, None, false).unwrap();
        assert_eq!(waiting.position.x, 0.);
        assert!(!waiting.finished);
        assert_eq!(waiting.start_sound.unwrap().name, "we012");
        let flying = travel.advance(0.5, true, Some("flyup"), false).unwrap();
        assert_eq!(flying.position.x, 100.);
        assert!(!flying.finished);
        let landed = travel.advance(1., true, Some("flydown"), false).unwrap();
        assert_eq!(landed.position.x, 100.);
        assert!(!landed.finished);
        assert!(!travel.moving);
        let finished = travel.advance(0., true, None, true).unwrap();
        assert!(finished.finished);
        assert_eq!(finished.stop_sound, Some("we012"));

        let mut disabled =
            XueJianTravel::new(Vec3::new(0., 0., 0.), Vec3::new(100., 0., 0.)).unwrap();
        disabled.advance(0., true, None, false).unwrap();
        let stopped = disabled.advance(0.1, false, Some("flyup"), false).unwrap();
        assert!(stopped.finished);
        assert_eq!(stopped.position.x, 20.);
        assert_eq!(stopped.stop_sound, Some("we012"));
    }

    #[test]
    fn zi_xuan_travel_spins_at_720_deg_per_sec_plays_we013_and_restores_heading_on_end() {
        let mut travel = ZiXuanTravel::new(Vec3::new(0., 0., 0.), Vec3::new(100., 0., 0.)).unwrap();
        let waiting = travel.advance(1., true, None, false).unwrap();
        assert_eq!(waiting.position.x, 0.);
        assert!(!waiting.finished);
        let sound = waiting.start_sound.unwrap();
        assert_eq!(sound.name, "we013");
        assert!(!sound.looping);
        assert_eq!(waiting.footstep_volume, Some(0.4));
        let initial_yaw = waiting.yaw_degrees.unwrap();

        let spinning = travel.advance(0.25, true, Some("flyup"), false).unwrap();
        assert_eq!(spinning.position.x, 50.);
        assert!(!spinning.finished);
        assert!((spinning.yaw_degrees.unwrap() - (initial_yaw + 180.)).abs() < 1e-3);

        // Stepping past destination moves to 150.0 on the overshoot frame, then the
        // next frame's heading check snaps back to 100.0 and stops motion until authored end.
        let overshot = travel.advance(0.5, true, None, false).unwrap();
        assert_eq!(overshot.position.x, 150.);
        assert!(!overshot.finished);
        let snapped_back = travel.advance(0., true, None, false).unwrap();
        assert_eq!(snapped_back.position.x, 100.);
        assert!(!snapped_back.finished);
        assert!(!travel.moving);

        let finished = travel.advance(0., true, Some("over"), false).unwrap();
        assert!(finished.finished);
        assert_eq!(finished.stop_sound, Some("we013"));
        assert_eq!(finished.yaw_degrees, Some(initial_yaw));

        // Short distance (< 2.0) snaps immediately without starting animation/sound.
        let mut near = ZiXuanTravel::new(Vec3::new(0., 0., 0.), Vec3::new(1., 0., 0.)).unwrap();
        assert!(!near.needs_animation());
        let snapped = near.advance(0.1, true, None, false).unwrap();
        assert!(snapped.finished);
        assert_eq!(snapped.position.x, 1.);
        assert!(snapped.start_sound.is_none());
    }

    #[test]
    #[ignore = "requires PAL3_XUE_TRAVEL_ORACLE from the original executable"]
    fn xue_jian_travel_matches_native_marker_position_and_audio_frames() {
        let data: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_XUE_TRAVEL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in data["cases"].as_array().unwrap() {
            let vector = |key: &str| {
                reflected(Vec3::new(
                    case[key][0].as_f64().unwrap() as f32,
                    case[key][1].as_f64().unwrap() as f32,
                    case[key][2].as_f64().unwrap() as f32,
                ))
            };
            let mut travel = XueJianTravel::new(vector("start"), vector("target")).unwrap();
            for frame in case["frames"].as_array().unwrap() {
                let step = travel
                    .advance(
                        frame["delta"].as_f64().unwrap(),
                        frame["enabled"].as_bool().unwrap(),
                        frame["event"].as_str(),
                        false,
                    )
                    .unwrap();
                assert_eq!(step.finished, frame["done"].as_bool().unwrap(), "{frame}");
                assert_eq!(travel.moving, frame["moving"].as_bool().unwrap(), "{frame}");
                let position = reflected(step.position);
                for (i, value) in [position.x, position.y, position.z].into_iter().enumerate() {
                    let expected = frame["position"][i].as_f64().unwrap() as f32;
                    assert!(
                        (value - expected).abs() < 0.0002,
                        "{frame}: {value} != {expected}"
                    );
                }
                assert!(
                    (step.yaw_degrees.unwrap_or(0.) - frame["yaw"].as_f64().unwrap() as f32).abs()
                        < 0.0002,
                    "{frame}"
                );
                let mut events = vec![];
                if step.start_animation {
                    events.push(serde_json::json!(["animation", 31]));
                }
                if let Some(volume) = step.footstep_volume {
                    events.push(serde_json::json!(["footstep", f64::from(volume)]));
                }
                if let Some(sound) = step.start_sound {
                    events.push(serde_json::json!([
                        "play",
                        sound.name,
                        u8::from(!sound.looping)
                    ]));
                }
                if let Some(sound) = step.stop_sound {
                    events.push(serde_json::json!(["stop", sound]));
                }
                assert_eq!(serde_json::Value::Array(events), frame["events"], "{frame}");
            }
        }
    }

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
                    events.push(serde_json::json!([
                        "play",
                        sound.name,
                        u8::from(!sound.looping)
                    ]));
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
