use std::{
    any::Any,
    cell::{Cell, RefCell},
    rc::Rc,
};

use radiance::{
    comdef::IArmatureComponentImpl,
    components::mesh::{
        armature::{ArmatureComponent, PlaybackContext, PlaybackPolicy, PlaybackStep},
        hanim_bone::{BoneInterpolator, sample_frames},
        skinned_mesh::AnimKeyFrame,
    },
    math::Mat44,
};

use super::math::renderware_sqrt;

/// RenderWare HAnim type-1 bone interpolator (polynomial `acos`/`sin` and
/// unnormalized quaternion rotation matrix).
#[derive(Debug, Default, Clone, Copy)]
pub struct RenderWareTypeOneInterpolator;

impl BoneInterpolator for RenderWareTypeOneInterpolator {
    fn sample_matrix(&self, frames: &[AnimKeyFrame], time: f32) -> Option<Mat44> {
        if frames.is_empty() {
            return None;
        }
        let (mut from, to, mut weight) = sample_frames(frames, time);
        // RenderWare continues to evaluate the final segment at the endpoint.
        if from == to && from > 0 && frames[from - 1].timestamp < frames[to].timestamp {
            from -= 1;
            weight = 1.0;
        }
        Some(renderware_type_one_matrix(
            &frames[from],
            &frames[to],
            weight,
        ))
    }
}

pub fn renderware_type_one_matrix(from: &AnimKeyFrame, to: &AnimKeyFrame, weight: f32) -> Mat44 {
    let a = from.rotation;
    let b = to.rotation;
    let dot = a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w;
    let (wa, wb) = if dot.abs() >= 0.999 {
        (1.0 - weight, weight)
    } else {
        let angle = hanim_acos(dot.abs());
        let inv_sin = 1.0 / hanim_sin(angle);
        (
            hanim_sin((1.0 - weight) * angle) * inv_sin,
            hanim_sin(weight * angle) * inv_sin,
        )
    };
    let wb = if dot < 0.0 { -wb } else { wb };
    let x = wa * a.x + wb * b.x;
    let y = wa * a.y + wb * b.y;
    let z = wa * a.z + wb * b.z;
    let w = wa * a.w + wb * b.w;
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    let xy = x * y;
    let xz = x * z;
    let yz = y * z;
    let wx = w * x;
    let wy = w * y;
    let wz = w * z;
    // Type 1 applies the raw interpolant, including its non-unit length.
    let mut matrix = Mat44::new_identity();
    matrix[0] = [
        1.0 - 2.0 * (yy + zz),
        2.0 * (xy - wz),
        2.0 * (xz + wy),
        from.position.x + (to.position.x - from.position.x) * weight,
    ];
    matrix[1] = [
        2.0 * (xy + wz),
        1.0 - 2.0 * (xx + zz),
        2.0 * (yz - wx),
        from.position.y + (to.position.y - from.position.y) * weight,
    ];
    matrix[2] = [
        2.0 * (xz - wy),
        2.0 * (yz + wx),
        1.0 - 2.0 * (xx + yy),
        from.position.z + (to.position.z - from.position.z) * weight,
    ];
    matrix
}

fn hanim_acos(dot: f32) -> f32 {
    // The type-1 interpolator uses the positive half of the acos kernel.
    if dot <= f32::from_bits(0x2300_0000) {
        return std::f32::consts::FRAC_PI_2;
    }
    let t = if dot < 0.5 {
        dot * dot
    } else {
        (1.0 - dot) * 0.5
    };
    let p = (3.479_331e-5 * t + 0.000_791_535) * t - 0.040_055_536;
    let p = (p * t + 0.201_212_53) * t - 0.325_565_81;
    let p = (p * t + 0.166_666_67) * t;
    let q = (((0.077_038_154 * t - 0.688_283_98) * t + 2.020_945_8) * t - 2.403_395) * t + 1.0;
    let r = p / q;
    if dot < 0.5 {
        let half_pi_high = f32::from_bits(0x3fc9_0fda);
        half_pi_high - (dot - (7.549_789_4e-8 - r * dot))
    } else {
        let s = renderware_sqrt(t);
        let high = f32::from_bits(s.to_bits() & !0xfff);
        let correction = (t - high * high) / (high + s);
        ((r * s + correction) + high) * 2.0
    }
}

fn hanim_sin(x: f32) -> f32 {
    let z = x * x;
    let p = (1.589_691e-10 * z - 2.505_076e-8) * z + 2.755_731_4e-6;
    let p = ((p * z - 0.000_198_412_7) * z + 0.008_333_334) * z - 0.166_666_67;
    p * (z * x) + x
}

/// Playback policy for PAL4 RenderWare skinned actors and rigid frame-clocked
/// GOB/script actions.
#[derive(Default)]
pub struct RenderWarePlaybackPolicy {
    actor_playback: Cell<bool>,
    actor_cycle_completed: Cell<bool>,
    script_action: Cell<bool>,
    frame_clock: Cell<bool>,
    gob_clip_alias: RefCell<Option<String>>,
    gob_cycles: Cell<i32>,
    gob_paused: Cell<bool>,
    gob_script_completed: Cell<bool>,
    gob_model_cycle: Cell<bool>,
    gob_retained_cycle_task: Cell<Option<i32>>,
}

impl RenderWarePlaybackPolicy {
    pub fn new_actor() -> Rc<Self> {
        Rc::new(Self {
            actor_playback: Cell::new(true),
            ..Self::default()
        })
    }

    pub fn new_frame_clock() -> Rc<Self> {
        Rc::new(Self::default())
    }
}

impl PlaybackPolicy for RenderWarePlaybackPolicy {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn on_set_animation(&self) {
        self.gob_clip_alias.borrow_mut().take();
        self.actor_cycle_completed.set(false);
        self.script_action.set(false);
        self.gob_paused.set(false);
        self.gob_script_completed.set(false);
        self.gob_model_cycle.set(false);
        self.gob_retained_cycle_task.set(None);
        self.frame_clock.set(false);
    }

    fn on_clear_animation(&self) {
        self.gob_clip_alias.borrow_mut().take();
        self.actor_cycle_completed.set(false);
        self.script_action.set(false);
        self.gob_paused.set(false);
        self.gob_script_completed.set(false);
        self.gob_model_cycle.set(false);
        self.gob_retained_cycle_task.set(None);
        self.frame_clock.set(false);
    }

    fn on_set_looping(&self, looping: bool) {
        if looping {
            self.script_action.set(false);
        }
    }

    fn on_stop_sample_time(&self) -> Option<f32> {
        self.frame_clock.get().then_some(0.0)
    }

    fn reset_events_on_set_animation(&self) -> bool {
        self.actor_playback.get()
    }

    fn step(&self, ctx: &PlaybackContext, repeat_count: &mut u32) -> PlaybackStep {
        let new_tick = ctx.tick + ctx.delta_sec;
        self.actor_cycle_completed
            .set(self.actor_playback.get() && ctx.length > 0. && new_tick >= ctx.length);
        if self.frame_clock.get() {
            let pending_handoff = self.gob_retained_cycle_task.get() == Some(0);
            if self.script_action.get() && !ctx.looping && *repeat_count == 0 {
                // The positive-count task finishes one poll after it counts
                // the final wrap, without advancing the clip again.
                self.gob_script_completed.set(true);
                return PlaybackStep::Hold { pause: true };
            }
            if self.gob_paused.get() {
                // A paused native model retains its last completion flag.
                *repeat_count = repeat_count.saturating_sub(1);
                return PlaybackStep::Hold { pause: false };
            }
            if !pending_handoff {
                self.gob_retained_cycle_task.set(None);
            }
            self.gob_model_cycle.set(new_tick >= ctx.length);
            let mut pause = false;
            let time = if new_tick >= ctx.length {
                let gob_cycles = self.gob_cycles.get();
                let gob_stops = gob_cycles == 1;
                if gob_cycles > 0 {
                    self.gob_cycles.set(gob_cycles - 1);
                }
                let hold_end = if !ctx.looping && !pending_handoff {
                    let remaining = repeat_count.saturating_sub(1);
                    *repeat_count = remaining;
                    if remaining == 0 && (ctx.hold_end || !self.script_action.get()) {
                        pause = true;
                        self.gob_script_completed.set(self.script_action.get());
                    } else if gob_stops {
                        self.gob_paused.set(true);
                    }
                    ctx.hold_end
                } else {
                    if gob_stops {
                        if pending_handoff {
                            self.gob_paused.set(true);
                        } else {
                            pause = true;
                        }
                    }
                    false
                };
                // The model rewinds before the task decides where to pause.
                if hold_end { ctx.length } else { 0. }
            } else {
                new_tick
            };
            return PlaybackStep::SampleFrames { time, pause };
        }
        if self.script_action.get() && new_tick >= ctx.length {
            let remaining = repeat_count.saturating_sub(1);
            *repeat_count = remaining;
            let pause = remaining == 0;
            return if ctx.hold_end {
                PlaybackStep::DetachedEnd {
                    end: ctx.length,
                    delta: ctx.length - ctx.tick,
                    pause,
                }
            } else {
                PlaybackStep::DetachedLoopEnd {
                    end: ctx.length,
                    pause,
                }
            };
        }
        if self.actor_playback.get()
            && !ctx.frame_driven
            && ctx.looping
            && ctx.length > 0.
            && new_tick >= ctx.length
        {
            return PlaybackStep::DetachedLoopEnd {
                end: ctx.length,
                pause: false,
            };
        }
        PlaybackStep::Default
    }
}

fn with_rw_policy<R>(
    armature: &ArmatureComponent,
    f: impl FnOnce(&RenderWarePlaybackPolicy) -> R,
) -> R {
    if let Some(policy) = armature.playback_policy() {
        if let Some(rw) = policy.as_any().downcast_ref::<RenderWarePlaybackPolicy>() {
            return f(rw);
        }
    }
    let policy = RenderWarePlaybackPolicy::new_frame_clock();
    armature.set_playback_policy(Some(policy.clone()));
    f(&policy)
}

/// Extension trait attaching RenderWare actor playback and frame-clocked GOB
/// action helpers to [`ArmatureComponent`] without leaking RW semantics into
/// `radiance`.
pub trait RenderWareArmatureExt {
    /// Use PAL4's RenderWare actor playback and type-1 pose sampling.
    fn use_renderware_actor_playback(&self);

    fn renderware_actor_cycle_completed(&self) -> bool;

    /// Configure an installed PAL4 actor clip for a positive script count.
    fn set_renderware_script_cycles(&self, cycles: u32);

    /// Start a rigid type-1 ACTION clip on the authoritative clip clock.
    fn play_renderware_action(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        duration: f32,
        play_times: i32,
    );

    /// Set the authored ACTION budget independently of the current script clip.
    fn set_renderware_gob_cycles(&self, play_times: i32);

    /// Start a rigid type-1 clip owned by a PAL4 `giObjectDoAction` task.
    fn play_renderware_object_script_action(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        duration: f32,
        play_times: i32,
    );

    fn resume_renderware_object_script_action(&self, play_times: i32) -> bool;
    fn set_renderware_object_clip_alias(&self, alias: &str);
    fn restart_renderware_object_script_action(&self, alias: &str, play_times: i32) -> bool;
    fn renderware_object_script_completed(&self) -> Option<bool>;
    fn reactivate_renderware_object_action(&self, autoplay: bool, hold_end: bool);
    fn has_renderware_retained_cycle_task(&self) -> bool;
    fn poll_renderware_retained_cycle_task(&self) -> bool;
}

impl RenderWareArmatureExt for ArmatureComponent {
    fn renderware_actor_cycle_completed(&self) -> bool {
        self.playback_policy().is_some_and(|policy| {
            policy
                .as_any()
                .downcast_ref::<RenderWarePlaybackPolicy>()
                .is_some_and(|rw| rw.actor_cycle_completed.get())
        })
    }

    fn use_renderware_actor_playback(&self) {
        if let Some(policy) = self.playback_policy() {
            if let Some(rw) = policy.as_any().downcast_ref::<RenderWarePlaybackPolicy>() {
                rw.actor_playback.set(true);
            } else {
                self.set_playback_policy(Some(RenderWarePlaybackPolicy::new_actor()));
            }
        } else {
            self.set_playback_policy(Some(RenderWarePlaybackPolicy::new_actor()));
        }
        self.set_bone_interpolator(Rc::new(RenderWareTypeOneInterpolator));
    }

    fn set_renderware_script_cycles(&self, cycles: u32) {
        with_rw_policy(self, |policy| {
            debug_assert!(policy.actor_playback.get() && cycles > 0);
            policy.script_action.set(true);
        });
        self.set_looping(false);
        self.set_repeat_count(cycles);
        self.set_hold_end(cycles == 1);
    }

    fn play_renderware_action(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        duration: f32,
        play_times: i32,
    ) {
        self.set_renderware_gob_cycles(play_times);
        start_renderware_frame_action(self, keyframes, duration, play_times);
    }

    fn set_renderware_gob_cycles(&self, play_times: i32) {
        with_rw_policy(self, |policy| {
            policy.gob_cycles.set(play_times);
            policy.gob_paused.set(false);
        });
    }

    fn play_renderware_object_script_action(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        duration: f32,
        play_times: i32,
    ) {
        start_renderware_frame_action(self, keyframes, duration, play_times);
        with_rw_policy(self, |policy| {
            policy.script_action.set(true);
        });
        if play_times == -1 {
            self.set_looping(false);
            self.set_hold_end(true);
        }
    }

    fn resume_renderware_object_script_action(&self, play_times: i32) -> bool {
        let Some(policy) = self.playback_policy() else {
            return false;
        };
        let Some(policy) = policy.as_any().downcast_ref::<RenderWarePlaybackPolicy>() else {
            return false;
        };
        if !policy.frame_clock.get() {
            return false;
        }
        self.set_looping(play_times <= 0 && play_times != -1);
        self.set_repeat_count(play_times.max(1) as u32);
        self.set_hold_end(play_times == -1);
        policy.gob_paused.set(false);
        policy.gob_script_completed.set(false);
        policy.gob_retained_cycle_task.set(
            (policy.gob_model_cycle.get() && (play_times > 0 || play_times == -1))
                .then_some(play_times),
        );
        policy.script_action.set(true);
        self.play();
        true
    }

    fn set_renderware_object_clip_alias(&self, alias: &str) {
        with_rw_policy(self, |policy| {
            policy.gob_clip_alias.replace(Some(alias.to_owned()));
        });
    }

    fn restart_renderware_object_script_action(&self, alias: &str, play_times: i32) -> bool {
        let Some(policy) = self.playback_policy() else {
            return false;
        };
        let Some(policy) = policy.as_any().downcast_ref::<RenderWarePlaybackPolicy>() else {
            return false;
        };
        if !policy.frame_clock.get()
            || !policy
                .gob_clip_alias
                .borrow()
                .as_deref()
                .is_some_and(|current| current.eq_ignore_ascii_case(alias))
        {
            return false;
        }
        self.stop();
        self.resume_renderware_object_script_action(play_times)
    }

    fn renderware_object_script_completed(&self) -> Option<bool> {
        let policy = self.playback_policy()?;
        let rw = policy.as_any().downcast_ref::<RenderWarePlaybackPolicy>()?;
        (rw.frame_clock.get() && rw.script_action.get()).then(|| rw.gob_script_completed.get())
    }

    fn reactivate_renderware_object_action(&self, autoplay: bool, hold_end: bool) {
        let Some(policy) = self.playback_policy() else {
            return;
        };
        let Some(rw) = policy.as_any().downcast_ref::<RenderWarePlaybackPolicy>() else {
            return;
        };
        if !rw.frame_clock.get() {
            return;
        }
        if rw.gob_cycles.get() == 0 {
            self.pause();
            self.seek_sampled_animation(if hold_end {
                self.animation_length()
            } else {
                0.
            });
        } else if autoplay {
            self.play();
        } else {
            self.pause();
        }
    }

    fn has_renderware_retained_cycle_task(&self) -> bool {
        self.playback_policy().is_some_and(|policy| {
            policy
                .as_any()
                .downcast_ref::<RenderWarePlaybackPolicy>()
                .is_some_and(|rw| rw.gob_retained_cycle_task.get().is_some())
        })
    }

    fn poll_renderware_retained_cycle_task(&self) -> bool {
        let Some(policy) = self.playback_policy() else {
            return false;
        };
        let Some(rw) = policy.as_any().downcast_ref::<RenderWarePlaybackPolicy>() else {
            return false;
        };
        match rw.gob_retained_cycle_task.get() {
            None => false,
            Some(count @ (-1 | 0)) => {
                self.pause();
                self.seek_sampled_animation(if count == -1 {
                    self.animation_length()
                } else {
                    0.
                });
                rw.gob_script_completed.set(true);
                rw.gob_retained_cycle_task.set(None);
                false
            }
            Some(count) => {
                rw.gob_retained_cycle_task.set(Some(count - 1));
                if count > 1 {
                    self.set_repeat_count((count - 1) as u32);
                }
                true
            }
        }
    }
}

fn start_renderware_frame_action(
    armature: &ArmatureComponent,
    keyframes: Vec<Vec<AnimKeyFrame>>,
    duration: f32,
    play_times: i32,
) {
    debug_assert!(duration.is_finite() && duration > 0.);
    // Ensure policy is installed before set_animation so on_set_animation runs consistently.
    with_rw_policy(armature, |_| {});
    armature.set_animation(keyframes, Vec::new());
    armature.set_animation_length(duration);
    armature.set_looping(play_times <= 0);
    armature.set_repeat_count(play_times.max(1) as u32);
    armature.set_hold_end(false);
    with_rw_policy(armature, |policy| {
        policy.frame_clock.set(true);
    });
    armature.set_bone_interpolator(Rc::new(RenderWareTypeOneInterpolator));
    armature.set_bones_external_clock(true);
    armature.sample_bones_at(0.);
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::math::{Quaternion, Vec3};

    #[test]
    fn type_one_interpolator_evaluates_final_segment_at_endpoint() {
        let frames = vec![
            AnimKeyFrame {
                rotation: Quaternion::new(0.0, 0.0, 0.0, 1.0),
                position: Vec3::new(0.0, 0.0, 0.0),
                timestamp: 0.0,
            },
            AnimKeyFrame {
                rotation: Quaternion::new(0.0, 0.70710677, 0.0, 0.70710677),
                position: Vec3::new(1.0, 2.0, 3.0),
                timestamp: 1.0,
            },
        ];
        let interp = RenderWareTypeOneInterpolator;
        let at_end = interp.sample_matrix(&frames, 1.0).unwrap();
        let direct = renderware_type_one_matrix(&frames[0], &frames[1], 1.0);
        assert_eq!(at_end.floats(), direct.floats());
    }

    #[test]
    fn actor_policy_rewinds_on_loop_wrap_and_pauses_on_final_script_cycle() {
        let policy = RenderWarePlaybackPolicy::new_actor();
        let mut repeat = 1;
        let loop_ctx = PlaybackContext {
            tick: 0.9,
            delta_sec: 0.2,
            length: 1.0,
            looping: true,
            hold_end: false,
            frame_driven: false,
        };
        assert_eq!(
            policy.step(&loop_ctx, &mut repeat),
            PlaybackStep::DetachedLoopEnd {
                end: 1.0,
                pause: false
            }
        );

        policy.script_action.set(true);
        let mut repeat = 1;
        let script_ctx = PlaybackContext {
            tick: 0.75,
            delta_sec: 0.5,
            length: 1.0,
            looping: false,
            hold_end: true,
            frame_driven: false,
        };
        assert_eq!(
            policy.step(&script_ctx, &mut repeat),
            PlaybackStep::DetachedEnd {
                end: 1.0,
                delta: 0.25,
                pause: true
            }
        );
        assert_eq!(repeat, 0);
    }

    #[test]
    fn frame_clock_policy_counts_gob_cycles_and_script_post_wrap_pause() {
        let policy = RenderWarePlaybackPolicy::new_frame_clock();
        policy.frame_clock.set(true);
        policy.script_action.set(true);
        policy.gob_cycles.set(1);

        let mut repeat = 1;
        let ctx = PlaybackContext {
            tick: 0.9,
            delta_sec: 0.2,
            length: 1.0,
            looping: false,
            hold_end: false,
            frame_driven: true,
        };
        // First wrap rewinds to 0 and sets gob_paused without pausing yet.
        assert_eq!(
            policy.step(&ctx, &mut repeat),
            PlaybackStep::SampleFrames {
                time: 0.0,
                pause: false
            }
        );
        assert_eq!(repeat, 0);

        // Next tick sees repeat == 0 on a positive-count script action and pauses.
        assert_eq!(
            policy.step(&ctx, &mut repeat),
            PlaybackStep::Hold { pause: true }
        );
    }
}
