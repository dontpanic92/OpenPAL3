use anyhow::{Result, bail};
use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt},
    components::mesh::AnimatedMeshComponent,
    math::Vec3,
};

use crate::openpal3::{comdef::IRoleController, scene::RoleController};

use super::{
    actor_animation::ActorAnimation,
    movement::{
        TravelSound, TravelStep, apply_heading, finite, heading, length, normalize, reflected,
    },
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BlinkAlpha {
    Opaque,
    Translucent(f32),
}

impl BlinkAlpha {
    // Original 0x50ab10 disables alpha override above 0.98, not at 1.
    pub(super) fn from_native_request(enabled: bool, value: f32) -> Self {
        if enabled && value <= 0.98f32 {
            Self::Translucent(value)
        } else {
            Self::Opaque
        }
    }
}

pub struct BlinkStep {
    pub travel: TravelStep,
    pub alpha: BlinkAlpha,
    pub particle: Option<(u32, Vec3)>,
}

pub(super) fn blink_departure_particle(slot: usize, mut position: Vec3) -> (u32, Vec3) {
    position.y -= 20.;
    (if slot == 0 { 222 } else { 221 }, position)
}

/// PAL3A `0x500843` scalar phase, after the blink callback's distance gate.
/// Deliberately separate from live travel, pose selection and model alpha.
#[cfg(feature = "pal3a")]
#[derive(Debug, Default)]
pub enum Pal3aBlinkFade {
    #[default]
    FadingOut,
    FadingIn,
    Finished,
}

#[cfg(feature = "pal3a")]
#[derive(Debug, PartialEq)]
pub struct Pal3aBlinkFadeStep {
    pub opacity: f32,
    pub snap_to_destination: bool,
    pub finished: bool,
}

#[cfg(feature = "pal3a")]
impl Pal3aBlinkFade {
    /// `opacity` is the current model sample, not the previous scalar request.
    /// A completed callback emits no further requests.
    pub fn advance(
        &mut self,
        delta_sec: f64,
        opacity: f32,
        eligible: bool,
        condition23: bool,
    ) -> Result<Option<Pal3aBlinkFadeStep>> {
        if !delta_sec.is_finite() || delta_sec < 0. || !opacity.is_finite() {
            bail!("Invalid PAL3A blink clock or opacity");
        }
        let cap = if condition23 { 0.44f32 } else { 1. };
        let mut snap_to_destination = false;
        let (mut opacity, at_cap) = match self {
            Self::FadingOut => {
                let next = (-2.5f64).mul_add(delta_sec, f64::from(opacity));
                if next < 0. {
                    *self = Self::FadingIn;
                    snap_to_destination = true;
                    (0., false)
                } else {
                    (next as f32, false)
                }
            }
            Self::FadingIn => {
                // Retail compares the stored f32 on fade-in, but not on fade-out.
                let next = 2.5f64.mul_add(delta_sec, f64::from(opacity)) as f32;
                (next, next >= cap)
            }
            Self::Finished => return Ok(None),
        };
        let finished = at_cap || !eligible;
        if finished {
            *self = Self::Finished;
            opacity = cap;
        }
        Ok(Some(Pal3aBlinkFadeStep {
            opacity: opacity.min(1.),
            snap_to_destination,
            finished,
        }))
    }
}

/// Scalar 0x50c970 plus 0x50ab10 alpha policy.
#[derive(Clone)]
pub struct BlinkTravel {
    slot: usize,
    position: Vec3,
    destination: Vec3,
    rest_yaw: f32,
    yaw: Option<f32>,
    initialized: bool,
    fading_out: bool,
    finished: bool,
}

impl BlinkTravel {
    pub fn new(slot: usize, position: Vec3, destination: Vec3, rest_yaw: f32) -> Result<Self> {
        if slot >= 11 || !finite(position) || !finite(destination) || !rest_yaw.is_finite() {
            bail!("Invalid blink travel actor or coordinates");
        }
        Ok(Self {
            slot,
            position: reflected(position),
            destination: reflected(destination),
            rest_yaw,
            yaw: None,
            initialized: false,
            fading_out: true,
            finished: false,
        })
    }

    fn needs_animation(&self) -> bool {
        !self.initialized
            && !self.finished
            && length(Vec3::sub(&self.destination, &self.position)) >= 2.
    }

    /// `alpha` is the current model property, as observed after selecting the
    /// idle clip. Do not clamp negative fade samples before the next update.
    pub fn advance(
        &mut self,
        delta_sec: f64,
        enabled: bool,
        alpha: f32,
        condition23: bool,
    ) -> Result<BlinkStep> {
        if !delta_sec.is_finite() || delta_sec < 0. || !alpha.is_finite() {
            bail!("Invalid blink travel clock or alpha");
        }
        let mut step = BlinkStep {
            travel: TravelStep {
                position: reflected(self.position),
                yaw_degrees: self.yaw,
                finished: self.finished,
                start_animation: false,
                start_sound: None,
                stop_sound: None,
                footstep_volume: None,
            },
            alpha: BlinkAlpha::from_native_request(true, alpha),
            particle: None,
        };
        if self.finished {
            return Ok(step);
        }
        if !self.initialized {
            let remaining = Vec3::sub(&self.destination, &self.position);
            if !finite(remaining) {
                bail!("Invalid blink travel displacement");
            }
            if length(remaining) < 2. {
                self.position = self.destination;
                self.finished = true;
                step.travel.position = reflected(self.position);
                step.travel.finished = true;
                step.alpha = BlinkAlpha::Opaque;
                return Ok(step);
            }
            self.initialized = true;
            self.yaw = Some(heading(normalize(remaining)));
            step.travel.start_animation = true; // Native idle clip z04.
            step.travel.footstep_volume = Some(0.01);
            step.travel.start_sound = Some(TravelSound {
                name: "we014",
                looping: false,
            });
            step.particle = Some(blink_departure_particle(
                self.slot,
                reflected(self.position),
            ));
        }
        let maximum = if condition23 { 0.44f32 } else { 1. };
        // Rounding delta*2.5 first loses the native strict-zero crossing at 0.4s.
        let next = if self.fading_out {
            (-2.5f64).mul_add(delta_sec, f64::from(alpha))
        } else {
            2.5f64.mul_add(delta_sec, f64::from(alpha))
        };
        let mut next_alpha = next as f32;
        if self.fading_out {
            // Exactly zero still belongs to fade-out. The teleport also
            // restores captured rest yaw rather than keeping approach yaw.
            if next < 0. {
                self.fading_out = false;
                self.position = self.destination;
                self.yaw = Some(self.rest_yaw);
            }
        } else if next >= f64::from(maximum) {
            next_alpha = maximum;
            self.finished = true;
            step.travel.stop_sound = Some("we014");
        }
        if !enabled {
            next_alpha = maximum;
            self.finished = true;
            step.travel.stop_sound = Some("we014");
        }
        step.travel.position = reflected(self.position);
        step.travel.yaw_degrees = self.yaw;
        step.travel.finished = self.finished;
        step.alpha = BlinkAlpha::from_native_request(next_alpha < 1., next_alpha);
        Ok(step)
    }
}

fn blink_idle_clip_with(
    clips: super::action_clips::CombatActionClips,
    slot: usize,
) -> &'static str {
    if slot < 5 { clips.pre_attack } else { "z1" }
}

#[cfg(test)]
fn blink_idle_clip(slot: usize) -> &'static str {
    blink_idle_clip_with(super::action_clips::CombatActionClips::PAL3, slot)
}

/// Body binding only. Attached weapon models and group cancellation remain
/// separate owners; dropping or invalidating this task must not reset them.
pub struct ActorBlinkTravel {
    entity: ComRc<IEntity>,
    controller: ComRc<IRoleController>,
    motion: BlinkTravel,
    clips: super::action_clips::CombatActionClips,
    animation: Option<ActorAnimation>,
    playback_id: u64,
    mesh_playback_id: u64,
}

impl ActorBlinkTravel {
    pub fn new(
        entity: ComRc<IEntity>,
        slot: usize,
        destination: Vec3,
        rest_yaw: f32,
    ) -> Result<Self> {
        Self::new_with_clips(
            entity,
            slot,
            destination,
            rest_yaw,
            super::action_clips::CombatActionClips::PAL3,
        )
    }

    pub(crate) fn new_with_clips(
        entity: ComRc<IEntity>,
        slot: usize,
        destination: Vec3,
        rest_yaw: f32,
        clips: super::action_clips::CombatActionClips,
    ) -> Result<Self> {
        let motion = BlinkTravel::new(
            slot,
            entity.transform().borrow().position(),
            destination,
            rest_yaw,
        )?;
        let controller = RoleController::get_role_controller(entity.clone())
            .ok_or_else(|| anyhow::anyhow!("Missing blink role controller"))?;
        let role = controller.inner::<RoleController>();
        Self::preflight(role, &motion, clips)?;
        Ok(Self {
            entity,
            playback_id: role.playback_id(),
            mesh_playback_id: role
                .active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id(),
            controller,
            motion,
            clips,
            animation: None,
        })
    }

    fn preflight(
        role: &RoleController,
        motion: &BlinkTravel,
        clips: super::action_clips::CombatActionClips,
    ) -> Result<()> {
        if !role.is_active() || role.auto_play_idle() {
            bail!("Blink requires a battle-owned active role");
        }
        if motion.needs_animation() {
            let clip = blink_idle_clip_with(clips, motion.slot);
            if !role.prepare_anim(clip) {
                bail!("Missing blink idle animation {clip}");
            }
            if !role.supports_model_alpha() {
                bail!("Unsupported blink model alpha");
            }
        }
        Ok(())
    }

    pub fn advance(
        &mut self,
        delta_sec: f64,
        enabled: bool,
        condition23: bool,
    ) -> Result<BlinkStep> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid actor blink delta");
        }
        let role = self.controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Invalidated blink source");
        }
        if let Some(animation) = &mut self.animation {
            animation
                .poll()
                .map_err(|error| anyhow::anyhow!("Invalidated blink idle: {error:?}"))?;
        } else if role.playback_id() != self.playback_id
            || role
                .active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id()
                != self.mesh_playback_id
        {
            bail!("Invalidated blink playback");
        }
        let mut motion = self.motion.clone();
        let previous_alpha = role.model_alpha();
        let step = motion.advance(
            delta_sec,
            enabled,
            previous_alpha.unwrap_or(1.),
            condition23,
        )?;
        let alpha = match step.alpha {
            BlinkAlpha::Opaque => None,
            BlinkAlpha::Translucent(value) => Some(value),
        };
        // Apply before publishing the idle geometry. A failed clip activation
        // must leave both the old model property and scalar phase intact.
        if !role.set_model_alpha(alpha) {
            bail!("Cannot apply blink model alpha");
        }
        if step.travel.start_animation {
            match ActorAnimation::start_loop(
                self.controller.clone(),
                blink_idle_clip_with(self.clips, self.motion.slot),
            ) {
                Ok(animation) => self.animation = Some(animation),
                Err(error) => {
                    role.set_model_alpha(previous_alpha);
                    bail!("Cannot start blink idle: {error:?}");
                }
            }
        }
        let transform = self.entity.transform();
        let mut transform = transform.borrow_mut();
        if let Some(yaw) = step.travel.yaw_degrees {
            apply_heading(&mut transform, yaw);
        }
        transform.set_position(&step.travel.position);
        self.motion = motion;
        Ok(step)
    }

    /// Queue resumption restarts the callback at the current position/alpha,
    /// not at the interrupted task's old animation clock.
    pub fn reinitialize(&mut self) -> Result<()> {
        let role = self.controller.inner::<RoleController>();
        let motion = BlinkTravel::new(
            self.motion.slot,
            self.entity.transform().borrow().position(),
            reflected(self.motion.destination),
            self.motion.rest_yaw,
        )?;
        Self::preflight(role, &motion, self.clips)?;
        self.animation = None;
        self.motion = motion;
        self.playback_id = role.playback_id();
        self.mesh_playback_id = role
            .active_animation()
            .inner::<AnimatedMeshComponent>()
            .playback_id();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "pal3a")]
    #[test]
    fn pal3a_fade_keeps_exact_zero_then_snaps_once_at_zero_opacity() {
        let mut fade = Pal3aBlinkFade::default();
        let zero = fade.advance(0.125, 0.3125, true, false).unwrap().unwrap();
        assert_eq!(
            zero,
            Pal3aBlinkFadeStep {
                opacity: 0.,
                snap_to_destination: false,
                finished: false,
            }
        );
        let snap = fade
            .advance(0.125, zero.opacity, true, false)
            .unwrap()
            .unwrap();
        assert!(snap.snap_to_destination);
        assert_eq!(snap.opacity, 0.);
        assert!(!snap.finished);
        let rising = fade.advance(0.125, 0., true, false).unwrap().unwrap();
        assert_eq!(rising.opacity, 0.3125);
        assert!(!rising.snap_to_destination && !rising.finished);
    }

    #[cfg(feature = "pal3a")]
    #[test]
    fn pal3a_fade_crossing_and_cap_use_different_rounding_boundaries() {
        for (condition23, cap, rounded_up_delta) in [
            (false, 1., 0.4f64.next_down()),
            (true, 0.44f32, f64::from(0.44f32) / 2.5 - 1e-10),
        ] {
            let mut fade = Pal3aBlinkFade::default();
            let above_zero = fade
                .advance(0.4f64.next_down(), 1., true, condition23)
                .unwrap()
                .unwrap();
            assert!(above_zero.opacity > 0. && !above_zero.snap_to_destination);
            let snap = fade.advance(0.4, 1., true, condition23).unwrap().unwrap();
            assert!(snap.snap_to_destination);
            let below_cap = fade
                .advance(0.125, 0.125, true, condition23)
                .unwrap()
                .unwrap();
            assert_eq!(below_cap.opacity, 0.4375);
            assert!(!below_cap.finished);
            let done = fade
                .advance(rounded_up_delta, 0., true, condition23)
                .unwrap()
                .unwrap();
            assert_eq!(done.opacity, cap);
            assert!(done.finished && !done.snap_to_destination);
            assert!(
                fade.advance(0.125, cap, true, condition23)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[cfg(feature = "pal3a")]
    #[test]
    fn pal3a_fade_applies_ineligibility_after_the_snap_decision() {
        for (sample, condition23, cap, snap) in [(0.8, false, 1., false), (0.3, true, 0.44, true)] {
            let mut fade = Pal3aBlinkFade::default();
            let stopped = fade
                .advance(0.125, sample, false, condition23)
                .unwrap()
                .unwrap();
            assert_eq!(stopped.opacity, cap);
            assert_eq!(stopped.snap_to_destination, snap);
            assert!(stopped.finished);
        }
    }

    #[test]
    fn blink_waits_past_zero_then_restores_yaw_and_finishes_after_fade_in() {
        let mut motion =
            BlinkTravel::new(2, Vec3::new(0., 0., 0.), Vec3::new(100., 0., 0.), 37.).unwrap();
        let first = motion.advance(0.2, true, 1., false).unwrap();
        assert!(!first.travel.start_sound.unwrap().looping);
        assert_eq!(first.travel.position.x, 0.);
        assert_eq!(first.alpha, BlinkAlpha::Translucent(0.5));
        assert!(!first.travel.finished);
        let zero = motion.advance(0., true, 0., false).unwrap();
        assert_eq!(zero.travel.position.x, 0.);
        let jumped = motion.advance(0.1, true, 0., false).unwrap();
        assert_eq!(jumped.travel.position.x, 100.);
        assert_eq!(jumped.travel.yaw_degrees, Some(37.));
        assert_eq!(jumped.alpha, BlinkAlpha::Translucent(-0.25));
        assert!(!jumped.travel.finished);
        let opaque = motion.advance(0.5, true, -0.25, false).unwrap();
        assert_eq!(opaque.alpha, BlinkAlpha::Opaque);
        assert!(opaque.travel.finished);
        assert_eq!(opaque.travel.stop_sound, Some("we014"));
    }

    #[test]
    fn blink_disabled_actor_does_not_skip_to_the_destination_or_leave_sound_running() {
        let mut motion =
            BlinkTravel::new(2, Vec3::new(0., 0., 0.), Vec3::new(100., 0., 0.), 0.).unwrap();
        assert!(motion.advance(f64::NAN, true, 1., false).is_err());
        let stopped = motion.advance(0., false, 1., false).unwrap();
        assert!(stopped.travel.start_animation);
        assert!(stopped.travel.finished);
        assert_eq!(stopped.travel.position.x, 0.);
        assert_eq!(stopped.alpha, BlinkAlpha::Opaque);
        assert_eq!(stopped.travel.stop_sound, Some("we014"));
        let mut hidden =
            BlinkTravel::new(2, Vec3::new(0., 0., 0.), Vec3::new(100., 0., 0.), 0.).unwrap();
        let stopped = hidden.advance(0., false, 0.1, true).unwrap();
        assert_eq!(stopped.alpha, BlinkAlpha::Translucent(0.44));
        let mut close =
            BlinkTravel::new(2, Vec3::new(0., 0., 0.), Vec3::new(1., 0., 0.), 0.).unwrap();
        let step = close.advance(0., false, 0.2, true).unwrap();
        assert_eq!(step.travel.position.x, 1.);
        assert_eq!(step.alpha, BlinkAlpha::Opaque);
        assert!(step.travel.finished);
        assert!(step.travel.start_sound.is_none() && step.particle.is_none());
    }

    #[test]
    fn blink_preserves_extended_zero_crossing_and_condition23_fade_in_cap() {
        let mut motion =
            BlinkTravel::new(2, Vec3::new(0., 0., 0.), Vec3::new(100., 0., 0.), 37.).unwrap();
        let jumped = motion.advance(0.4, true, 1., true).unwrap();
        assert_eq!(jumped.travel.position.x, 100.);
        let BlinkAlpha::Translucent(alpha) = jumped.alpha else {
            panic!("Fade-out must retain its negative sample");
        };
        assert!(alpha < 0.);
        assert!(!jumped.travel.finished);
        let finished = motion.advance(0.2, true, alpha, true).unwrap();
        assert_eq!(finished.alpha, BlinkAlpha::Translucent(0.44));
        assert!(finished.travel.finished);
        assert_eq!(finished.travel.stop_sound, Some("we014"));
    }

    #[test]
    fn boss_720_enemy_slot_blink_uses_enemy_idle_clip_and_particle_221() {
        assert_eq!(blink_idle_clip(2), "z04");
        assert_eq!(blink_idle_clip(5), "z1");
        let mut motion =
            BlinkTravel::new(5, Vec3::new(0., 0., 0.), Vec3::new(100., 0., 0.), 180.).unwrap();
        let first = motion.advance(0.2, true, 1., false).unwrap();
        assert_eq!(first.particle.map(|(id, _)| id), Some(221));
        assert_eq!(first.travel.start_sound.map(|s| s.name), Some("we014"));
        let jumped = motion.advance(0.3, true, 0.5, false).unwrap();
        assert_eq!(jumped.travel.position.x, 100.);
        assert_eq!(jumped.travel.yaw_degrees, Some(180.));
        let done = motion.advance(0.6, true, -0.25, false).unwrap();
        assert!(done.travel.finished);
        assert_eq!(done.alpha, BlinkAlpha::Opaque);
        assert_eq!(done.travel.stop_sound, Some("we014"));
    }

    #[test]
    #[ignore = "requires PAL3_BLINK_TRAVEL_ORACLE from the original executable"]
    fn blink_travel_matches_original_fade_teleport_and_model_alpha_policy() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_BLINK_TRAVEL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle["cases"].as_array().unwrap().is_empty());
        for case in oracle["cases"].as_array().unwrap() {
            let vector = |key: &str| {
                reflected(Vec3::new(
                    case[key][0].as_f64().unwrap() as f32,
                    case[key][1].as_f64().unwrap() as f32,
                    case[key][2].as_f64().unwrap() as f32,
                ))
            };
            let mut motion = BlinkTravel::new(
                case["slot"].as_u64().unwrap() as usize,
                vector("start"),
                vector("target"),
                case["rest_yaw"].as_f64().unwrap() as f32,
            )
            .unwrap();
            for frame in case["frames"].as_array().unwrap() {
                let step = motion
                    .advance(
                        frame["delta"].as_f64().unwrap(),
                        frame["enabled"].as_bool().unwrap(),
                        frame["alpha_before"].as_f64().unwrap() as f32,
                        case["condition23"].as_bool().unwrap(),
                    )
                    .unwrap();
                assert_eq!(
                    step.travel.finished,
                    frame["done"].as_bool().unwrap(),
                    "{case}"
                );
                let position = reflected(step.travel.position);
                for (i, value) in [position.x, position.y, position.z].into_iter().enumerate() {
                    assert!(
                        (value - frame["position"][i].as_f64().unwrap() as f32).abs() < 0.0002,
                        "{case}"
                    );
                }
                assert!(
                    (step.travel.yaw_degrees.unwrap_or(0.) - frame["yaw"].as_f64().unwrap() as f32)
                        .abs()
                        < 0.0002,
                    "{case}"
                );
                let (transparent, alpha) = match step.alpha {
                    BlinkAlpha::Opaque => (false, 1.),
                    BlinkAlpha::Translucent(value) => (true, value),
                };
                assert_eq!(
                    transparent,
                    frame["transparent"].as_bool().unwrap(),
                    "{case}"
                );
                assert!(
                    (alpha - frame["alpha_after"].as_f64().unwrap() as f32).abs() < 0.000002,
                    "{case}"
                );
                let mut events = vec![];
                if step.travel.start_animation {
                    events.push(serde_json::json!(["animation", 32]));
                }
                if let Some((id, position)) = step.particle {
                    let position = reflected(position);
                    events.push(serde_json::json!([
                        "particle",
                        id,
                        [position.x, position.y, position.z]
                    ]));
                }
                if let Some(volume) = step.travel.footstep_volume {
                    events.push(serde_json::json!(["footstep", f64::from(volume)]));
                }
                if let Some(sound) = step.travel.start_sound {
                    events.push(serde_json::json!([
                        "play",
                        sound.name,
                        u8::from(!sound.looping)
                    ]));
                }
                if let Some(sound) = step.travel.stop_sound {
                    events.push(serde_json::json!(["stop", sound]));
                }
                let mut native_events = frame["events"].as_array().unwrap().clone();
                // Native completion and disabled checks can both stop we014
                // in one update; TravelStep coalesces that idempotent request.
                native_events.dedup_by(|a, b| a == b && a[0] == "stop");
                assert_eq!(events, native_events, "{case}");
            }
        }
    }
}
