use radiance::platform_time::Instant;
use std::{
    cell::{Ref, RefCell, RefMut},
    rc::Rc,
};

use crate::{
    openpal3::{
        appraisal_art,
        asset_manager::AssetManager,
        coin_throw::{self, Stake},
        combat::{
            encounters::EncounterWaitRegistry,
            trial::{self, StoryBattleTrial},
        },
        directors::SceneManagerExtensions,
        ghost_hunt::{
            CLAMP_TOOL, CURSE_TOOL, FIRE_TOOL, GhostHuntArena, GhostHuntResult, PAPER_TOOL,
            SHADOW_TOOL, SHOP_TOOLS,
        },
        loaders::stats::StatsData,
        minigames::{
            APPRAISAL_PAIRS, AppraisalPhase, AppraisalSession, HideAndSeekOutcome,
            HideAndSeekSession, MinigameKind, SKIING_COURSE_LENGTH, SKIING_TREASURE_IDS,
            SkiingInput, SkiingPhase, SkiingSession, parse_appraise_dft, record_minigame_unlock,
        },
        scene::{
            FieldPointerTarget, LadderTestResult, NpcApproach, NpcInteraction,
            RoleAnimationRepeatMode, RoleController, RoleState, ScnScene, WorldInteraction,
        },
        skiing::{SkiingCourse, SkiingPresentation},
        states::{global_state::GlobalState, persistent_state::PersistentState},
        ui::{
            Pal3StatusRenderer,
            ghost_hunt_result::{self, ResultAction},
            minimap::{MinimapStyle, compass_owns_pointer},
        },
    },
    scripting::sce::{
        fade::FadeController,
        vm::{SceExecutionOptions, SceVm, ScriptInstanceId},
    },
    utils::{MovementInput, get_camera_rotation, get_moving_direction},
};

use crosscom::ComRc;
use log::debug;
use radiance::{
    audio::{AudioEngine, AudioMemorySource, Codec},
    comdef::{IDirector, IDirectorImpl, IEntity, IEntityExt, IScene, ISceneExt, ISceneManager},
    input::{Axis, InputEngine, Key},
    math::{Mat44, Vec3},
    radiance::UiManager,
};
use radiance_scripting::UiManagerImmediateExt;

#[cfg(feature = "agent")]
use crate::agent_common::AgentBridge;

pub struct AdventureDirector {
    props: RefCell<AdventureDirectorProps>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldGait {
    Walk,
    Run,
}

impl FieldGait {
    fn speed(self) -> f32 {
        match self {
            Self::Walk => 100.,
            Self::Run => 200.,
        }
    }
}

#[derive(Default)]
struct FieldClickState {
    release_ms: Option<u32>,
    gait: Option<FieldGait>,
    held_polls: u32,
    steering: bool,
}

impl FieldClickState {
    fn poll(&mut self, down: bool, pressed: bool, now: u32) {
        if down {
            if self.held_polls == 0 || pressed {
                self.gait = Some(match self.gait {
                    None => FieldGait::Walk,
                    Some(_) => FieldGait::Run,
                });
                self.release_ms = None;
                self.held_polls = 0;
                self.steering = false;
            }
            self.held_polls = self.held_polls.saturating_add(1);
        } else {
            self.steering = false;
            self.held_polls = 0;
            let released = *self.release_ms.get_or_insert(now);
            if now.wrapping_sub(released) > 100 {
                self.gait = None;
            }
        }
    }

    fn retarget(&self, dt: f32) -> bool {
        self.steering && self.held_polls as f32 * dt > 0.5
    }
}

#[derive(Default)]
struct FieldMouseMovement {
    clicks: FieldClickState,
    route: Option<FieldMouseRoute>,
}

struct FieldMouseRoute {
    waypoints: Vec<Vec3>,
    target: Vec3,
    gait: FieldGait,
    layer: usize,
    role: i32,
}

impl FieldMouseRoute {
    fn next_waypoint(&mut self, position: Vec3) -> Option<Vec3> {
        while let Some(point) = self.waypoints.last() {
            if (point.x - position.x).hypot(point.z - position.z) > 0.5 {
                return Some(*point);
            }
            self.waypoints.pop();
        }
        None
    }
}

impl FieldMouseMovement {
    fn retarget(
        &mut self,
        target: Option<Vec3>,
        gait: FieldGait,
        layer: usize,
        role: i32,
        plan: impl FnOnce(Vec3) -> Option<Vec<Vec3>>,
    ) {
        if let Some(target) = target
            && self.route.as_ref().is_none_or(|route| {
                route.gait != gait
                    || route.layer != layer
                    || route.role != role
                    || (route.target.x - target.x).hypot(route.target.z - target.z) > 0.5
            })
            && let Some(waypoints) = plan(target)
        {
            self.route = Some(FieldMouseRoute {
                target,
                waypoints,
                gait,
                layer,
                role,
            });
        }
    }
}

fn field_footstep_cue(
    game: crate::GameType,
    role: i32,
    movement: RoleState,
    terrain: Option<u8>,
    field_movement_locked: bool,
) -> Option<&'static str> {
    use crate::GameType::{PAL3, PAL3A};
    match (game, movement) {
        (PAL3, RoleState::Walking | RoleState::Running) => {
            let surface = match terrain {
                Some(7) => 1,
                Some(5) => 2,
                Some(11) => 3,
                _ => 0,
            };
            let bank = if movement == RoleState::Running {
                ["we022a", "we022b", "we022c", "we022d"]
            } else {
                ["we021a", "we021b", "we021c", "we021d"]
            };
            Some(bank[surface])
        }
        (PAL3A, RoleState::Walking) if !field_movement_locked => Some("we007"),
        (PAL3A, RoleState::Running) if !field_movement_locked => {
            Some(if role == 2 { "we045" } else { "we008" })
        }
        _ => None,
    }
}

#[derive(Default)]
struct FieldFootsteps {
    cue: Option<&'static str>,
    source: Option<Box<dyn AudioMemorySource>>,
}

struct FieldStandingIdle {
    elapsed: f32,
    delay: f32,
    playback: Option<(i32, u64)>,
}

impl Default for FieldStandingIdle {
    fn default() -> Self {
        Self {
            elapsed: 0.,
            delay: 30.,
            playback: None,
        }
    }
}

impl FieldStandingIdle {
    fn clear_elapsed(&mut self) {
        self.elapsed = 0.;
        self.playback = None;
    }

    fn advance(&mut self, delta: f32, random: impl FnOnce() -> u32) -> bool {
        self.elapsed += delta;
        if self.elapsed <= self.delay {
            return false;
        }
        self.elapsed = 0.;
        self.delay = (30 + random() % 30) as f32;
        true
    }
}

impl FieldFootsteps {
    fn update(&mut self, cue: Option<&'static str>, state: &GlobalState) {
        if self.cue != cue {
            if let Some(mut source) = self.source.take() {
                source.stop();
            }
            self.cue = cue;
            if let Some(cue) = cue {
                match state.asset_mgr().load_snd_data(cue) {
                    Ok(data) => {
                        let mut source = state.create_sound_source();
                        source.set_data(data, Codec::Wav);
                        source.play(true);
                        self.source = Some(source);
                    }
                    Err(error) => log::warn!("Cannot play field footsteps {cue}: {error}"),
                }
            }
        }
        if let Some(source) = &mut self.source {
            source.update();
        }
    }
}

fn pal3_arrow_motion(
    [left, right, up, down]: [Option<bool>; 4],
    camera_right: Vec3,
    camera_forward: Vec3,
    was_running: bool,
) -> Option<(Vec3, bool)> {
    let horizontal = right
        .map(|fresh| (1., fresh))
        .or(left.map(|fresh| (-1., fresh)));
    let vertical = up
        .map(|fresh| (1., fresh))
        .or(down.map(|fresh| (-1., fresh)));
    // PAL3 41e421 / PAL3A 41c052: vertical selects the mode last, unless already running.
    let walking = vertical.or(horizontal)?.1 && !was_running;
    let right = Vec3::new(camera_right.x, 0., camera_right.z);
    let forward = Vec3::normalized(&Vec3::new(camera_forward.x, 0., camera_forward.z));
    let direction = Vec3::add(
        &Vec3::scalar_mul(horizontal.map_or(0., |axis| axis.0), &right),
        &Vec3::scalar_mul(vertical.map_or(0., |axis| axis.0), &forward),
    );
    Some((Vec3::normalized(&direction), walking))
}

fn pal3_keyboard_motion(
    input: MovementInput,
    camera_basis: &Mat44,
    was_running: bool,
) -> Option<(Vec3, bool)> {
    if input.arrows.iter().all(Option::is_none)
        || input.dpad.contains(&true)
        || input.stick != [0.; 2]
    {
        return None;
    }

    pal3_arrow_motion(
        input.arrows,
        Vec3::new(camera_basis[0][0], camera_basis[1][0], camera_basis[2][0]),
        Vec3::new(
            -camera_basis[0][2],
            -camera_basis[1][2],
            -camera_basis[2][2],
        ),
        was_running,
    )
}

#[derive(Default)]
struct SceneMovementGate {
    arrows: [bool; 4],
    dpad: [bool; 4],
    stick: bool,
}

impl SceneMovementGate {
    fn latch(&mut self, input: MovementInput) {
        self.arrows = input.arrows.map(|key| key.is_some());
        self.dpad = input.dpad;
        self.stick = input.stick != [0.; 2];
    }

    fn observe(&mut self, input: MovementInput) {
        for i in 0..4 {
            self.arrows[i] &= input.arrows[i].is_some();
            self.dpad[i] &= input.dpad[i];
        }
        self.stick &= input.stick != [0.; 2];
    }

    fn filter(&self, mut input: MovementInput) -> MovementInput {
        for i in 0..4 {
            if self.arrows[i] {
                input.arrows[i] = None;
            }
            input.dpad[i] &= !self.dpad[i];
        }
        if self.stick {
            input.stick = [0.; 2];
        }
        input
    }
}

fn adventure_jump_input(ui_clicked: bool, physical_pressed: bool, ui_captured: bool) -> bool {
    !ui_captured && (ui_clicked || physical_pressed)
}

fn field_interact_pressed(game: crate::GameType, mut pressed: impl FnMut(Key) -> bool) -> bool {
    pressed(Key::F) || (game.is_pal3_family() && pressed(Key::Space)) || pressed(Key::GamePadEast)
}

const FIELD_JUMP_KEY: Key = Key::J;

fn apply_pickup_rewards(
    persistent: &mut PersistentState,
    data: &StatsData,
    rewards: Vec<(i32, i32)>,
) -> (Vec<String>, usize) {
    let mut notices = vec![];
    let mut gain_sounds = 0;
    for (item_id, money) in rewards {
        if item_id != 0 {
            let granted = persistent.grant_world_item(item_id, data);
            log::info!("PAL3 world pickup item {item_id}: granted={granted}");
            if granted {
                notices.push(format!("得到{}", data.item(item_id as u32).unwrap().name));
                gain_sounds += 1;
            }
        }
        if money != 0 {
            let before = persistent.money();
            persistent.add_money(money);
            let after = persistent.money();
            let delta = after - before;
            log::info!("PAL3 world pickup money: {money}, actual change: {delta}");
            if after == 0 {
                notices.push("失去所有钱".into());
            } else if delta < 0 {
                notices.push(format!("失去{}文钱", -delta));
            } else {
                notices.push(format!("得到{delta}文钱"));
                gain_sounds += 1;
            }
        }
    }
    (notices, gain_sounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_click_class_and_hold_follow_retail_poll_boundaries() {
        for (up_elapsed, next) in [(100, FieldGait::Run), (101, FieldGait::Walk)] {
            let mut clicks = FieldClickState::default();
            clicks.poll(false, false, 900);
            clicks.poll(true, true, 1000);
            assert_eq!(clicks.gait, Some(FieldGait::Walk));
            clicks.poll(false, false, 1032);
            clicks.poll(false, false, 1032 + up_elapsed);
            clicks.poll(true, true, 1033 + up_elapsed);
            assert_eq!(clicks.gait, Some(next));
            clicks.steering = true;
            clicks.poll(true, false, 1350);
            assert!(!clicks.retarget(0.25));
            clicks.poll(true, false, 1600);
            assert!(clicks.retarget(0.25));
        }
    }

    #[test]
    fn released_click_and_failed_held_retargets_keep_the_admitted_route() {
        let start = Vec3::new_zeros();
        let bend = Vec3::new(12., 0., 12.);
        let end = Vec3::new(24., 0., 12.);
        let mut movement = FieldMouseMovement::default();
        movement.clicks.poll(true, true, 1000);
        movement.retarget(Some(end), FieldGait::Walk, 0, 0, |_| Some(vec![end, bend]));
        movement.clicks.poll(false, false, 1016);
        movement.retarget(None, FieldGait::Run, 0, 0, |_| {
            panic!("must not plan on a pick miss")
        });
        movement.retarget(Some(Vec3::UP), FieldGait::Run, 0, 0, |_| None);
        let route = movement.route.as_mut().unwrap();
        assert_eq!(route.gait, FieldGait::Walk);
        assert_eq!(route.next_waypoint(start).unwrap().x, bend.x);
        assert_eq!(route.next_waypoint(bend).unwrap().x, end.x);
        assert!(route.next_waypoint(end).is_none());
    }

    #[test]
    fn pal3_field_interaction_accepts_either_alias_but_not_jump() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            for keys in [
                &[Key::F][..],
                &[Key::Space][..],
                &[Key::GamePadEast][..],
                &[Key::F, Key::Space, Key::GamePadEast][..],
            ] {
                assert!(field_interact_pressed(game, |key| keys.contains(&key)));
            }
            assert!(!field_interact_pressed(game, |key| key == FIELD_JUMP_KEY));
        }
        assert!(!field_interact_pressed(crate::GameType::PAL4, |key| key == Key::Space));
    }

    #[test]
    fn standing_idle_waits_past_the_threshold_and_keeps_the_new_delay_after_movement() {
        let mut idle = FieldStandingIdle::default();
        assert!(!idle.advance(30., || panic!("threshold is strict")));
        assert!(idle.advance(0.01, || 59));
        assert!(!idle.advance(50., || panic!("new delay is 59 seconds")));
        idle.clear_elapsed();
        assert!(!idle.advance(59., || panic!("movement resets elapsed only")));
        assert!(idle.advance(0.01, || 30));
        assert_eq!(idle.delay, 30.);
    }

    #[test]
    fn field_footsteps_match_retail_gaits_and_surface_or_role_selection() {
        use crate::GameType::{PAL3, PAL3A};
        for (terrain, walk, run) in [
            (None, "we021a", "we022a"),
            (Some(7), "we021b", "we022b"),
            (Some(5), "we021c", "we022c"),
            (Some(11), "we021d", "we022d"),
            (Some(13), "we021a", "we022a"),
        ] {
            assert_eq!(
                field_footstep_cue(PAL3, 0, RoleState::Walking, terrain, false),
                Some(walk)
            );
            assert_eq!(
                field_footstep_cue(PAL3, 2, RoleState::Running, terrain, false),
                Some(run)
            );
            assert_eq!(
                field_footstep_cue(PAL3A, 2, RoleState::Walking, terrain, false),
                Some("we007")
            );
            assert_eq!(
                field_footstep_cue(PAL3A, 2, RoleState::Running, terrain, false),
                Some("we045")
            );
            assert_eq!(
                field_footstep_cue(PAL3A, 0, RoleState::Running, terrain, false),
                Some("we008")
            );
        }
        for game in [PAL3, PAL3A] {
            assert_eq!(
                field_footstep_cue(game, 0, RoleState::Idle, Some(7), false),
                None
            );
            assert_eq!(
                field_footstep_cue(game, 0, RoleState::PlayingAnimation, Some(7), false),
                None
            );
        }
    }

    #[test]
    fn field_footsteps_respect_each_titles_input_lock() {
        use crate::GameType::{PAL3, PAL3A};
        for (terrain, walk, run) in [
            (None, "we021a", "we022a"),
            (Some(7), "we021b", "we022b"),
            (Some(5), "we021c", "we022c"),
            (Some(11), "we021d", "we022d"),
        ] {
            for (movement, pal3_cue, pal3a_cue) in [
                (RoleState::Walking, Some(walk), Some("we007")),
                (RoleState::Running, Some(run), Some("we045")),
                (RoleState::Idle, None, None),
            ] {
                assert_eq!(
                    field_footstep_cue(PAL3, 2, movement, terrain, true),
                    pal3_cue
                );
                assert_eq!(field_footstep_cue(PAL3A, 2, movement, terrain, true), None);
                assert_eq!(
                    field_footstep_cue(PAL3A, 2, movement, terrain, false),
                    pal3a_cue
                );
            }
        }
    }

    #[test]
    fn adventure_mouse_jump_accepts_physical_or_imgui_press_but_not_ui_capture() {
        assert!(adventure_jump_input(true, false, false));
        assert!(adventure_jump_input(false, true, false));
        assert!(!adventure_jump_input(true, true, true));
        assert!(!adventure_jump_input(false, false, false));
    }

    #[test]
    fn scene_movement_gate_rearms_keyboard_and_dpad_independently() {
        let mut gate = SceneMovementGate::default();
        let mut input = MovementInput {
            arrows: [None, Some(false), None, None],
            dpad: [true, false, false, false],
            stick: [0.; 2],
        };
        let basis = Mat44::new_identity();
        // The directions cancel at the handoff but must both be latched.
        gate.latch(input);
        assert!(gate.filter(input).world_direction(&basis).norm() < 0.01);
        input.arrows[1] = None;
        gate.observe(input);
        assert!(gate.filter(input).world_direction(&basis).norm() < 0.01);
        input.arrows[1] = Some(true);
        gate.observe(input);
        let (direction, walking) = pal3_keyboard_motion(gate.filter(input), &basis, false).unwrap();
        assert!(direction.x > 0.99 && walking);
    }

    #[test]
    fn scene_movement_gate_requires_whole_stick_neutral() {
        let mut gate = SceneMovementGate::default();
        let mut input = MovementInput {
            arrows: [None; 4],
            dpad: [false; 4],
            stick: [1., 0.],
        };
        let basis = Mat44::new_identity();
        gate.latch(input);
        input.stick = [0., -0.5];
        gate.observe(input);
        assert!(gate.filter(input).world_direction(&basis).norm() < 0.01);
        input.dpad[2] = true;
        assert!(gate.filter(input).world_direction(&basis).z < -0.99);
        input.dpad[2] = false;
        input.stick = [0.; 2];
        gate.observe(input);
        input.stick = [0., -0.5];
        assert!(gate.filter(input).world_direction(&basis).z > 0.99);
    }

    #[test]
    fn pal3_arrows_walk_then_run_and_keep_running_through_a_fresh_turn() {
        let right = Vec3::new(1., 0., 0.);
        let forward = Vec3::new(0., -0.8, -0.6);
        let sample = |keys, running| pal3_arrow_motion(keys, right, forward, running);
        let fresh = Some(true);
        let held = Some(false);
        assert!(sample([None, fresh, None, None], false).unwrap().1);
        assert!(!sample([None, held, None, None], false).unwrap().1);
        let (diagonal, walking) = sample([None, held, fresh, None], false).unwrap();
        assert!(walking, "vertical key supplies the diagonal mode");
        assert!((diagonal.x + diagonal.z).abs() < 1e-6);
        let (direction, walking) = sample([held, fresh, fresh, held], true).unwrap();
        assert!(!walking, "a fresh direction must not interrupt a run");
        assert!(direction.x > 0. && direction.z < 0.);
        assert!(sample([None; 4], true).is_none());
    }

    #[test]
    #[ignore = "requires PAL3_KEYBOARD_ORACLE from the original keyboard and camera routines"]
    fn pal3_arrow_motion_matches_native_keyboard_oracle() {
        let cases: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_KEYBOARD_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in cases.as_array().unwrap() {
            let vector = |key| {
                let [x, y, z]: [f32; 3] = serde_json::from_value(case[key].clone()).unwrap();
                Vec3::new(x, y, z)
            };
            let keys: [u8; 4] = serde_json::from_value(case["keys"].clone()).unwrap();
            let result = pal3_arrow_motion(
                keys.map(|state| (state != 0).then_some(state == 1)),
                vector("right"),
                vector("forward"),
                case["previous"] == 2,
            );
            let (mode, velocity) = result.map_or((0, Vec3::new_zeros()), |(direction, walking)| {
                if walking {
                    (1, Vec3::scalar_mul(100., &direction))
                } else {
                    (2, Vec3::scalar_mul(200., &direction))
                }
            });
            assert_eq!(case["mode"], mode, "{case}");
            assert!(
                Vec3::sub(&velocity, &vector("velocity")).norm() < 0.001,
                "{case}"
            );
        }
    }

    #[test]
    fn pickup_feedback_only_sounds_for_valid_items_and_uses_actual_money_changes() {
        let data = crate::openpal3::loaders::stats::test_data();
        for (balance, amount, expected, sounds) in [
            (0, 25, "得到25文钱", 1),
            (100, -25, "失去25文钱", 0),
            (10, -25, "失去所有钱", 0),
            (0, -25, "失去所有钱", 0),
            (i32::MAX, 1, "失去所有钱", 0),
        ] {
            let mut state = PersistentState::new("OpenPAL3".into());
            state.add_money(-state.money());
            state.add_money(balance);
            let (notices, count) =
                apply_pickup_rewards(&mut state, &data, vec![(42, amount), (-1, 0), (0, 0)]);
            assert_eq!(
                notices,
                vec![
                    format!("得到{}", data.item(42).unwrap().name),
                    expected.into()
                ]
            );
            assert_eq!(count, sounds + 1);
            assert_eq!(state.inventory().quantity(42), 1);
            assert_eq!(state.money(), balance.wrapping_add(amount).max(0));
        }
        let mut state = PersistentState::new("OpenPAL3".into());
        assert_eq!(
            apply_pickup_rewards(&mut state, &data, vec![(-1, 0), (123456, 0)]),
            (vec![], 0)
        );
    }
}

ComObject_AdventureDirector!(super::AdventureDirector);

impl AdventureDirector {
    /// Build an `AdventureDirector` for launching a standalone cover minigame
    /// (BBTY) without queuing the story opening `init.sce` proc `51`.
    pub fn new_for_cover_minigame(
        app_name: &str,
        asset_mgr: Rc<AssetManager>,
        audio_engine: Rc<dyn AudioEngine>,
        input_engine: Rc<RefCell<dyn InputEngine>>,
        ui: Rc<UiManager>,
        scene_manager: ComRc<ISceneManager>,
        sce_vm_options: Option<SceExecutionOptions>,
        dialog_renderer: ComRc<crate::openpal3::comdef::IPal3DialogRenderer>,
        status_renderer: ComRc<crate::openpal3::comdef::IPal3StatusRenderer>,
        fades: Rc<RefCell<FadeController>>,
    ) -> Self {
        Self::new_inner(
            app_name,
            asset_mgr,
            audio_engine,
            input_engine,
            ui,
            scene_manager,
            sce_vm_options,
            dialog_renderer,
            status_renderer,
            fades,
            None,
            None,
        )
    }

    pub fn new(
        app_name: &str,
        asset_mgr: Rc<AssetManager>,
        audio_engine: Rc<dyn AudioEngine>,
        input_engine: Rc<RefCell<dyn InputEngine>>,
        ui: Rc<UiManager>,
        scene_manager: ComRc<ISceneManager>,
        sce_vm_options: Option<SceExecutionOptions>,
        dialog_renderer: ComRc<crate::openpal3::comdef::IPal3DialogRenderer>,
        status_renderer: ComRc<crate::openpal3::comdef::IPal3StatusRenderer>,
        fades: Rc<RefCell<FadeController>>,
        completion: Option<crate::openpal3::completion::CompletionSave>,
    ) -> Self {
        Self::new_inner(
            app_name,
            asset_mgr,
            audio_engine,
            input_engine,
            ui,
            scene_manager,
            sce_vm_options,
            dialog_renderer,
            status_renderer,
            fades,
            Some(51),
            completion,
        )
    }

    fn new_inner(
        app_name: &str,
        asset_mgr: Rc<AssetManager>,
        audio_engine: Rc<dyn AudioEngine>,
        input_engine: Rc<RefCell<dyn InputEngine>>,
        ui: Rc<UiManager>,
        scene_manager: ComRc<ISceneManager>,
        sce_vm_options: Option<SceExecutionOptions>,
        dialog_renderer: ComRc<crate::openpal3::comdef::IPal3DialogRenderer>,
        status_renderer: ComRc<crate::openpal3::comdef::IPal3StatusRenderer>,
        fades: Rc<RefCell<FadeController>>,
        initial_proc: Option<u32>,
        completion: Option<crate::openpal3::completion::CompletionSave>,
    ) -> Self {
        if asset_mgr.game().is_pal3_family() {
            fades.borrow_mut().clear();
        }
        let mut p_state = PersistentState::new(app_name.to_string());
        if asset_mgr.game().is_pal3_family() {
            p_state
                .stats_mut()
                .fill_all_resources(&asset_mgr.stats_data());
        }
        if let Some(completion) = completion {
            p_state.apply_completion_save(completion);
        }
        let p_state = Rc::new(RefCell::new(p_state));
        let mut global_state = GlobalState::new(asset_mgr.clone(), audio_engine.clone(), p_state);
        trial::enable_requested(&mut global_state);
        let mut sce_vm = SceVm::new(
            audio_engine.clone(),
            input_engine.clone(),
            ui.clone(),
            scene_manager.clone(),
            asset_mgr.load_init_sce(),
            "init".to_string(),
            asset_mgr.clone(),
            global_state,
            sce_vm_options,
            dialog_renderer,
            status_renderer,
            fades,
        );
        {
            let snapshot_scene_manager = scene_manager.clone();
            sce_vm
                .state()
                .install_save_camera_snapshot_provider(Rc::new(move || {
                    snapshot_scene_manager.scn_scene().and_then(|scene| {
                        scene
                            .inner::<crate::openpal3::scene::ScnScene>()
                            .camera_snapshot()
                    })
                }));
        }
        if let Some(proc_id) = initial_proc {
            sce_vm.call_proc(proc_id);
        }

        Self {
            props: RefCell::new(AdventureDirectorProps {
                input_engine,
                scene_manager,
                sce_vm,
                ui,
                combat_trial: StoryBattleTrial::default(),
                camera_rotation: 0.,
                hazard_cooldown: 0.,
                footsteps: FieldFootsteps::default(),
                standing_idle: FieldStandingIdle::default(),
                scene_movement_gate: SceneMovementGate::default(),
                pending_load: None,
                status_menu_open_last: false,
                encounter_waits: EncounterWaitRegistry::new(),
                tracked_scene_key: None,
                npc_interaction: None,
                coin_throw: None,
                field_mouse: FieldMouseMovement::default(),
                hide_and_seek: None,
                hide_and_seek_return_to_cover: false,
                appraisal: None,
                #[cfg(any(vulkan, wgpu_web))]
                appraisal_preview: Default::default(),
                appraisal_art: None,
                appraisal_return_to_cover: false,
                skiing: None,
                skiing_return_to_cover: false,
                ghost_hunt: None,
                encampment: None,
                minigame_uploader: None,
                row: None,
                #[cfg(feature = "agent")]
                agent_bridge: None,
            }),
        }
    }

    fn props_mut(&self) -> RefMut<'_, AdventureDirectorProps> {
        self.props.borrow_mut()
    }

    pub fn start_hide_and_seek(&self, is_cover: bool) {
        self.props_mut().start_hide_and_seek(is_cover);
    }

    pub fn start_appraisal(&self, is_cover: bool) {
        self.props_mut().start_appraisal(is_cover);
    }

    pub fn take_appraisal_return_to_cover(&self) -> bool {
        std::mem::replace(&mut self.props_mut().appraisal_return_to_cover, false)
    }

    pub fn start_skiing(&self, is_cover: bool) {
        self.props_mut().start_skiing(is_cover, None);
    }

    pub fn take_skiing_return_to_cover(&self) -> bool {
        std::mem::replace(&mut self.props_mut().skiing_return_to_cover, false)
    }

    pub fn take_hide_and_seek_return_to_cover(&self) -> bool {
        std::mem::replace(&mut self.props_mut().hide_and_seek_return_to_cover, false)
    }

    pub fn take_minigame_return_to_cover(&self) -> bool {
        let mut props = self.props_mut();
        let a = std::mem::replace(&mut props.hide_and_seek_return_to_cover, false);
        let b = std::mem::replace(&mut props.appraisal_return_to_cover, false);
        let c = std::mem::replace(&mut props.skiing_return_to_cover, false);
        a || b || c
    }

    pub fn load(
        app_name: &str,
        asset_mgr: Rc<AssetManager>,
        audio_engine: Rc<dyn AudioEngine>,
        input_engine: Rc<RefCell<dyn InputEngine>>,
        ui: Rc<UiManager>,
        scene_manager: ComRc<ISceneManager>,
        sce_vm_options: Option<SceExecutionOptions>,
        slot: i32,
        dialog_renderer: ComRc<crate::openpal3::comdef::IPal3DialogRenderer>,
        status_renderer: ComRc<crate::openpal3::comdef::IPal3StatusRenderer>,
        fades: Rc<RefCell<FadeController>>,
    ) -> Option<Self> {
        let p_state = match PersistentState::try_load(app_name, slot) {
            Ok(state) => state,
            Err(error) => {
                log::error!("Cannot load save {slot}: {error}");
                return None;
            }
        };
        let scene_name = p_state.scene_name();
        let sub_scene_name = p_state.sub_scene_name();
        if scene_name.is_none() || sub_scene_name.is_none() {
            log::error!("Cannot load save {}: scene or sub_scene is empty", slot);
            return None;
        }
        if !asset_mgr.scene_exists(
            scene_name.as_ref().unwrap(),
            sub_scene_name.as_ref().unwrap(),
        ) {
            log::error!("Cannot load save {slot}: saved scene is not installed");
            return None;
        }

        let show_loading = asset_mgr.game().is_pal3_family();
        if show_loading {
            fades.borrow_mut().clear();
        }
        let mut global_state = GlobalState::new(
            asset_mgr.clone(),
            audio_engine.clone(),
            Rc::new(RefCell::new(p_state)),
        );
        trial::enable_requested(&mut global_state);

        let mut sce_vm = SceVm::new(
            audio_engine.clone(),
            input_engine.clone(),
            ui.clone(),
            scene_manager.clone(),
            asset_mgr.load_sce(scene_name.as_ref().unwrap()),
            scene_name.as_ref().unwrap().clone(),
            asset_mgr.clone(),
            global_state,
            sce_vm_options,
            dialog_renderer,
            status_renderer,
            fades,
        );
        {
            let snapshot_scene_manager = scene_manager.clone();
            sce_vm
                .state()
                .install_save_camera_snapshot_provider(Rc::new(move || {
                    snapshot_scene_manager.scn_scene().and_then(|scene| {
                        scene
                            .inner::<crate::openpal3::scene::ScnScene>()
                            .camera_snapshot()
                    })
                }));
        }

        // don't draw curtain when loading a save
        sce_vm.state_mut().set_curtain(0.);
        sce_vm.state_mut().try_call_proc_by_name(&format!(
            "_{}_{}",
            scene_name.as_ref().unwrap(),
            sub_scene_name.as_ref().unwrap()
        ));

        let director = Self {
            props: RefCell::new(AdventureDirectorProps {
                input_engine,
                scene_manager: scene_manager.clone(),
                sce_vm,
                ui,
                combat_trial: StoryBattleTrial::default(),
                camera_rotation: 0.,
                hazard_cooldown: 0.,
                footsteps: FieldFootsteps::default(),
                standing_idle: FieldStandingIdle::default(),
                scene_movement_gate: SceneMovementGate::default(),
                pending_load: show_loading.then_some(SaveLoadPhase::Paint),
                status_menu_open_last: false,
                encounter_waits: EncounterWaitRegistry::new(),
                tracked_scene_key: None,
                npc_interaction: None,
                coin_throw: None,
                field_mouse: FieldMouseMovement::default(),
                hide_and_seek: None,
                hide_and_seek_return_to_cover: false,
                appraisal: None,
                #[cfg(any(vulkan, wgpu_web))]
                appraisal_preview: Default::default(),
                appraisal_art: None,
                appraisal_return_to_cover: false,
                skiing: None,
                skiing_return_to_cover: false,
                ghost_hunt: None,
                encampment: None,
                minigame_uploader: None,
                row: None,
                #[cfg(feature = "agent")]
                agent_bridge: None,
            }),
        };
        if !show_loading {
            let mut props = director.props_mut();
            props.create_scene(false);
            props.restore_scene();
        }
        Some(director)
    }

    pub fn sce_vm(&self) -> Ref<'_, SceVm> {
        Ref::map(self.props.borrow(), |p| &p.sce_vm)
    }

    pub fn sce_vm_mut(&self) -> RefMut<'_, SceVm> {
        RefMut::map(self.props.borrow_mut(), |p| &mut p.sce_vm)
    }

    /// Install the agent bridge so this director honors pause/step
    /// and exposes its tick rate to `/v1/state`. Called by
    /// `Pal3Service::set_agent_bridge` after the agent server is
    /// booted (so menus exit and a fresh `AdventureDirector` gets the
    /// bridge before its first tick).
    #[cfg(feature = "agent")]
    pub fn set_agent_bridge(&self, bridge: Rc<AgentBridge>) {
        self.props.borrow_mut().agent_bridge = Some(bridge);
    }

    pub fn set_rendering_engine(
        &self,
        rendering_engine: Rc<RefCell<dyn radiance::rendering::RenderingEngine>>,
    ) {
        self.props
            .borrow_mut()
            .sce_vm
            .global_state_mut()
            .set_rendering_engine(rendering_engine);
    }

    pub fn install_adventure_ui(
        &self,
        uploader: &radiance_scripting::services::sprite::SpriteUploader,
    ) {
        let mut props = self.props.borrow_mut();
        props
            .sce_vm
            .state_mut()
            .set_emote_uploader(uploader.clone());
        props
            .sce_vm
            .state_mut()
            .set_weather_uploader(uploader.clone());
        props
            .sce_vm
            .state_mut()
            .set_screen_frame_uploader(uploader.clone());
        props
            .sce_vm
            .state_mut()
            .set_field_ui_uploader(uploader.clone());
        props.minigame_uploader = Some(uploader.clone());
        if !props.sce_vm.global_state().story_battle().trial_enabled() {
            return;
        }
        if let Some(textures) = props.ui.texture_resolver() {
            let assets = props.sce_vm.global_state().asset_mgr().clone();
            props.combat_trial.install_ui(&assets, uploader, textures);
        }
    }

    /// Currently-installed bridge, if any. Used by `Pal3Service`'s
    /// agent dispatcher to inspect/replace it when a new director is
    /// pushed onto the scene manager.
    #[cfg(feature = "agent")]
    pub fn agent_bridge(&self) -> Option<Rc<AgentBridge>> {
        self.props.borrow().agent_bridge.clone()
    }

    pub fn is_loading(&self) -> bool {
        let props = self.props.borrow();
        props.pending_load.is_some() || props.sce_vm.is_loading()
    }

    pub fn is_in_combat(&self) -> bool {
        self.props
            .borrow()
            .sce_vm
            .global_state()
            .story_battle()
            .suspended()
    }

    #[cfg(feature = "agent")]
    pub(crate) fn is_in_ghost_hunt(&self) -> bool {
        self.props.borrow().ghost_hunt.is_some()
    }

    #[cfg(feature = "agent")]
    pub(crate) fn traversal_in_progress(&self) -> bool {
        self.props
            .borrow()
            .scene_manager
            .scn_scene()
            .is_some_and(|scene| {
                scene
                    .inner::<crate::openpal3::scene::ScnScene>()
                    .traversal_in_progress()
            })
    }

    /// Resolve the currently-controlled role entity (player slot
    /// returned by `GlobalState::role_controlled`). `None` when no
    /// scene is mounted or the role cannot be resolved.
    pub fn controlled_role_position(&self) -> Option<Vec3> {
        let p = self.props.borrow();
        if p.sce_vm.global_state().story_battle().suspended() {
            return None;
        }
        if p.scene_manager.scene().is_none() {
            return None;
        }
        let role = p.scene_manager.get_resolved_role(p.sce_vm.state(), -1)?;
        Some(role.transform().borrow().position())
    }

    /// Teleport the leader (the role returned by `role_controlled`)
    /// to `pos`. Mirrors the agent server's `/v1/player/teleport`
    /// semantics. Returns `false` when no scene/role is available.
    pub fn teleport_controlled_role(&self, pos: Vec3) -> bool {
        let p = self.props.borrow();
        if p.sce_vm.global_state().story_battle().suspended() {
            return false;
        }
        if p.scene_manager.scene().is_none() {
            return false;
        }
        let role = match p.scene_manager.get_resolved_role(p.sce_vm.state(), -1) {
            Some(r) => r,
            None => return false,
        };
        role.transform().borrow_mut().set_position(&pos);
        drop(p);
        // Mirror to persistent state so a subsequent save records the
        // teleported position.
        let mut pm = self.props.borrow_mut();
        pm.sce_vm
            .global_state_mut()
            .persistent_state_mut()
            .set_position(pos);
        true
    }
}

impl IDirectorImpl for AdventureDirector {
    fn activate(&self) {
        debug!("AdventureDirector activated");
    }

    fn update(&self, delta_sec: f32) -> Option<ComRc<IDirector>> {
        let frame_time = Instant::now();
        {
            let mut props = self.props_mut();
            let movement = MovementInput::sample(&*props.input_engine.borrow());
            props.scene_movement_gate.observe(movement);
            if let Some(phase) = props.pending_load {
                props.update_field_footsteps(None);
                props.finish_npc_interaction();
                props.coin_throw.take();
                match phase {
                    SaveLoadPhase::Paint => {
                        props.sce_vm.state().render_loading(0., 0.);
                        props.pending_load = Some(SaveLoadPhase::Create);
                    }
                    SaveLoadPhase::Create => {
                        props.create_scene(true);
                        props.sce_vm.state().render_loading(0., 0.);
                        props.pending_load = Some(SaveLoadPhase::Load);
                    }
                    SaveLoadPhase::Load => {
                        let progress = props
                            .scene_manager
                            .scn_scene()
                            .unwrap()
                            .inner::<crate::openpal3::scene::ScnScene>()
                            .advance_loading();
                        if progress == 1. {
                            props.restore_scene();
                            props.pending_load = None;
                        }
                        props.sce_vm.state().render_loading(progress, delta_sec);
                    }
                }
                if let Some(scene) = props.scene_manager.scene() {
                    scene.set_active(false);
                }
                return None;
            }
        }
        // Honor `/v1/time/pause` + `/v1/time/step`: when an agent
        // bridge is installed and we're paused with no pending steps,
        // skip the SCE tick so movement, animations, and the VM freeze.
        // Combat still draws its UI with a zero simulation delta.
        // Stepped frames use the
        // bridge-provided fixed `dt`.
        //
        // The same borrow also reads `/v1/time/fast_forward`, which we
        // push onto the SCE state so commands can skip input-blocked
        // waits (dialog / movie) and collapse timed tweens this frame.
        #[cfg(feature = "agent")]
        let loading = self.props.borrow().sce_vm.is_loading();
        #[cfg(feature = "agent")]
        let (effective_dt, fast_forward, advance) = match self.props.borrow().agent_bridge.as_ref()
        {
            Some(bridge) if loading => (delta_sec, bridge.fast_forward.get(), true),
            Some(bridge) => match bridge.effective_dt(delta_sec) {
                (true, dt) => (dt, bridge.fast_forward.get(), true),
                (false, _) => (0., bridge.fast_forward.get(), false),
            },
            None => (delta_sec, false, true),
        };
        #[cfg(not(feature = "agent"))]
        let (effective_dt, fast_forward, advance) = (delta_sec, false, true);
        let mut props = self.props_mut();
        if props.ghost_hunt.is_some() {
            props.update_field_footsteps(None);
            props.update_ghost_hunt(advance, effective_dt);
            return None;
        }
        if !advance && !props.sce_vm.global_state().story_battle().suspended() {
            props.update_field_footsteps(None);
            let scenes = props.scene_manager.clone();
            props.sce_vm.state_mut().draw_emotes(&scenes);
            #[cfg(not(vita))]
            props.submit_scene_emitters();
            props.draw_weather(frame_time);
            props.sce_vm.state().draw_inn_transition();
            props.sce_vm.state().finish_native_fades(None, true);
            return None;
        }
        if props
            .sce_vm
            .global_state()
            .asset_mgr()
            .game()
            .is_pal3_family()
        {
            props
                .sce_vm
                .global_state_mut()
                .persistent_state_mut()
                .advance_play_time(effective_dt);
        }
        let debug_fast_forward = props.sce_vm.global_state().debug_fast_forward();
        props
            .sce_vm
            .state_mut()
            .set_fast_forward(fast_forward || debug_fast_forward);
        let was_loading = props.sce_vm.is_loading();
        let scenes = props.scene_manager.clone();
        props
            .sce_vm
            .state_mut()
            .advance_emotes(&scenes, effective_dt);
        let mut footstep_cue = None;
        let next = props.do_update(effective_dt, &mut footstep_cue);
        props.update_field_footsteps(footstep_cue);
        if props.sce_vm.state().asset_mgr().game().is_pal3_family()
            && let Some(scene) = props.scene_manager.scn_scene()
        {
            scene
                .inner::<ScnScene>()
                .bind_ambient_sounds(props.sce_vm.global_state());
        }
        if props.sce_vm.state().switch_loading() {
            props.sce_vm.state().render_loading(-1., effective_dt);
        }
        if props.sce_vm.state().smelting() {
            let escape = props
                .input_engine
                .borrow()
                .get_key_state(Key::Escape)
                .pressed();
            if let Some(proc) = props
                .sce_vm
                .state_mut()
                .update_smelting_screen(effective_dt, escape)
            {
                props.sce_vm.call_proc(proc);
            }
        }
        if props.sce_vm.state().deal() {
            let escape = props
                .input_engine
                .borrow()
                .get_key_state(Key::Escape)
                .pressed();
            props.sce_vm.state_mut().update_deal(escape);
        }
        let notice_handled = if props.sce_vm.state().hockshop() {
            let enter = props
                .input_engine
                .borrow()
                .get_key_state(Key::Enter)
                .pressed();
            props
                .sce_vm
                .state_mut()
                .update_hockshop_notice(effective_dt, enter)
        } else {
            false
        };
        if props.sce_vm.state().hockshop() && !notice_handled {
            use crate::openpal3::hockshop_buy::BuyKeys;
            use crate::openpal3::hockshop_sale::SaleKeys;
            use crate::openpal3::ui::hockshop_invest::{AMOUNT_BASE, AMOUNT_END, CANCEL, CONFIRM};
            use crate::openpal3::ui::{HOCKSHOP_CHAT, HOCKSHOP_EXIT, HOCKSHOP_SETTINGS_BLOCKED};
            let (escape, buy_keys, sale_keys) = {
                let input = props.input_engine.borrow();
                let pressed = |key| input.get_key_state(key).pressed();
                let buy_keys = BuyKeys {
                    enter: pressed(Key::Enter),
                    page_up: pressed(Key::PageUp),
                    page_down: pressed(Key::PageDown),
                    space: pressed(Key::Space),
                };
                let sale_keys = SaleKeys {
                    enter: buy_keys.enter,
                    page_up: buy_keys.page_up,
                    page_down: buy_keys.page_down,
                    space: buy_keys.space,
                    left: pressed(Key::Left),
                    right: pressed(Key::Right),
                };
                (pressed(Key::Escape), buy_keys, sale_keys)
            };
            let child_handled = props
                .sce_vm
                .state_mut()
                .update_hockshop_sale(escape, sale_keys)
                || props
                    .sce_vm
                    .state_mut()
                    .update_hockshop_buy(effective_dt, escape, buy_keys);
            let action = if escape || child_handled {
                -1
            } else {
                props.sce_vm.state().render_hockshop()
            };
            match action {
                0 => props.sce_vm.state_mut().enter_hockshop_sale(),
                1 => props.sce_vm.state_mut().enter_hockshop_buy(),
                2 => props.sce_vm.state_mut().enter_hockshop_melon(),
                3 => props.sce_vm.state_mut().toggle_hockshop_dealin(),
                4 => props.sce_vm.state_mut().enter_hockshop_investment(),
                5 => props.sce_vm.state_mut().enter_hockshop_rest(),
                6 => props.sce_vm.state_mut().enter_hockshop_exhibit(),
                HOCKSHOP_CHAT => props.sce_vm.state_mut().finish_hockshop_chat(),
                HOCKSHOP_EXIT => props.sce_vm.state_mut().finish_hockshop_exit(),
                HOCKSHOP_SETTINGS_BLOCKED => props
                    .sce_vm
                    .state_mut()
                    .reject_hockshop_action_during_settings(),
                AMOUNT_BASE..=AMOUNT_END | CONFIRM | CANCEL => {
                    props
                        .sce_vm
                        .state_mut()
                        .handle_hockshop_investment_action(action);
                }
                504..=507 => props
                    .sce_vm
                    .state_mut()
                    .toggle_hockshop_settings_group((action - 504) as usize),
                508..=511 => props
                    .sce_vm
                    .state_mut()
                    .select_hockshop_setting((action - 508) as usize),
                _ => {}
            }
            if escape && !child_handled {
                props.sce_vm.state_mut().close_hockshop_screen();
            }
        }
        if let Some(started) = props.sce_vm.state().kill_flyer() {
            if props.sce_vm.state().render_kill_flyer(started) {
                props.sce_vm.state_mut().start_kill_flyer();
            }
            if props
                .input_engine
                .borrow()
                .get_key_state(Key::Escape)
                .pressed()
            {
                props.sce_vm.state_mut().settle_kill_flyer();
            }
        }
        if props.ghost_hunt.is_none() && !was_loading && !props.sce_vm.is_loading() {
            props.sce_vm.state_mut().draw_emotes(&scenes);
            #[cfg(not(vita))]
            props.submit_scene_emitters();
        }
        if !was_loading && next.is_none() {
            props.draw_weather(frame_time);
        }
        props.sce_vm.state().finish_native_fades(
            advance.then_some(effective_dt),
            !was_loading && !props.sce_vm.is_loading(),
        );
        if props.sce_vm.state().asset_mgr().game().is_pal3_family()
            && let Some(scene) = props.scene_manager.scn_scene()
        {
            let scene = scene.inner::<ScnScene>();
            props.refresh_field_waits(scene);
            scene.update_role_overlap_admission(
                props.sce_vm.global_state().role_input_counter(),
                !props.encounter_waits.is_idle(),
            );
        }
        next
    }

    fn deactivate(&self) {
        let mut props = self.props_mut();
        props.update_field_footsteps(None);
        props.finish_npc_interaction();
        props.coin_throw.take();
        props.leave_ghost_hunt();
        props.leave_encampment();
        props.leave_row();
        props.leave_skiing();
        #[cfg(any(vulkan, wgpu_web))]
        {
            props.appraisal_preview = Default::default();
        }
        props.sce_vm.global_state_mut().stop_combat_travel_sounds();
    }
}

struct FieldNpcInteraction {
    scene: ComRc<crate::openpal3::comdef::IScnSceneComponent>,
    interaction: NpcInteraction,
    script: Option<ScriptInstanceId>,
}

struct AdventureDirectorProps {
    input_engine: Rc<RefCell<dyn InputEngine>>,
    scene_manager: ComRc<ISceneManager>,
    sce_vm: SceVm,
    ui: Rc<UiManager>,
    combat_trial: StoryBattleTrial,
    camera_rotation: f32,
    hazard_cooldown: f32,
    footsteps: FieldFootsteps,
    standing_idle: FieldStandingIdle,
    scene_movement_gate: SceneMovementGate,
    pending_load: Option<SaveLoadPhase>,
    /// Whether the system menu was open at the end of the previous tick.
    /// Distinguishes "Escape just closed the menu during UI render" from
    /// "Escape opens the menu while exploring" so the same key edge cannot
    /// immediately reopen a menu that was just closed.
    status_menu_open_last: bool,
    encounter_waits: EncounterWaitRegistry,
    tracked_scene_key: Option<(String, String)>,
    npc_interaction: Option<FieldNpcInteraction>,
    coin_throw: Option<FieldCoinThrow>,
    field_mouse: FieldMouseMovement,
    hide_and_seek: Option<HideAndSeekSession>,
    hide_and_seek_return_to_cover: bool,
    appraisal: Option<AppraisalSession>,
    #[cfg(any(vulkan, wgpu_web))]
    appraisal_preview: crate::openpal3::appraisal_preview::AppraisalPreview,
    appraisal_art: Option<crate::openpal3::appraisal_art::AppraisalArt>,
    appraisal_return_to_cover: bool,
    skiing: Option<(SkiingSession, Option<SkiingCourse>, SkiingPresentation)>,
    skiing_return_to_cover: bool,
    ghost_hunt: Option<GhostHuntArena>,
    encampment: Option<crate::openpal3::encampment::Encampment>,
    minigame_uploader: Option<radiance_scripting::services::sprite::SpriteUploader>,
    row: Option<crate::openpal3::row::RowArena>,
    /// Agent-server bridge. `None` when the embedded HTTP listener
    /// is not running; `Some(_)` gates pause/step + provides the
    /// synthetic-input overlay backing `/v1/input/*`.
    #[cfg(feature = "agent")]
    agent_bridge: Option<Rc<AgentBridge>>,
}

struct FieldCoinThrow {
    scene: ComRc<IScene>,
    player: ComRc<IEntity>,
    phase: CoinThrowPhase,
}

enum CoinThrowPhase {
    Throwing([String; 4]),
    Stake,
    Paid(Stake, Option<(ComRc<IEntity>, [String; 2])>),
    Reward(CoinRewardActor),
}

struct CoinRewardActor(ComRc<IScene>, ComRc<IEntity>);

impl Drop for CoinRewardActor {
    fn drop(&mut self) {
        self.0.remove_entity(&self.1);
    }
}

#[derive(Clone, Copy)]
enum SaveLoadPhase {
    Paint,
    Create,
    Load,
}

impl AdventureDirectorProps {
    fn draw_weather(&mut self, frame_time: Instant) {
        let state = self.sce_vm.state();
        // Game Over still uses the field renderer (PAL3 mode 9, PAL3A mode 8).
        if !state.asset_mgr().game().is_pal3_family()
            || self.sce_vm.is_loading()
            || state.switch_loading()
            || state.completion_pending()
            || state.world_map_open()
            || state.kill_flyer().is_some()
            || state.global_state().story_battle().suspended()
            || self.skiing.is_some()
            || self.encampment.is_some()
            || self.row.is_some()
            || self.ghost_hunt.is_some()
        {
            return;
        }
        if let Some(scene) = self.scene_manager.scene() {
            self.sce_vm
                .state_mut()
                .render_weather(frame_time, &scene.camera());
        }
    }

    fn update_field_footsteps(&mut self, cue: Option<&'static str>) {
        self.footsteps.update(cue, self.sce_vm.global_state());
    }

    fn leave_encampment(&mut self) {
        if let Some(arena) = self.encampment.take() {
            arena.leave(&self.scene_manager);
        }
        self.sce_vm.state_mut().set_encampment_active(false);
    }

    fn leave_row(&mut self) {
        if let Some(arena) = self.row.take() {
            arena.leave(&self.scene_manager);
        }
        self.sce_vm.state_mut().set_row_active(false, 0);
    }

    fn leave_skiing(&mut self) {
        if let Some((_, Some(course), _)) = self.skiing.take() {
            course.leave(&self.scene_manager);
        }
        self.sce_vm.state_mut().set_skiing_active(false);
    }

    fn update_row(&mut self, dt: f32) -> bool {
        let Some(arena) = &self.row else { return false };
        if !arena.owns_current_scene(&self.scene_manager) {
            self.leave_row();
            return false;
        }
        if self
            .input_engine
            .borrow()
            .get_key_state(Key::Escape)
            .pressed()
        {
            let proc = self.sce_vm.state().row_proc().unwrap_or(0);
            self.leave_row();
            if proc > 0 {
                self.sce_vm.call_proc(proc as u32);
            }
            return true;
        }
        let confirm_key = {
            let input = self.input_engine.borrow();
            input.get_key_state(Key::Enter).pressed() || input.get_key_state(Key::Space).pressed()
        };
        if arena.intro_open() {
            let hp = arena.hp();
            let intro = arena.intro_text().to_string();
            if self
                .sce_vm
                .state()
                .render_row_hud(hp, Some(&intro), true, confirm_key)
            {
                self.row.as_mut().unwrap().dismiss_intro();
            }
            return true;
        }
        if arena.hp() == 0 {
            let retry = arena.retry_text().to_string();
            if self
                .sce_vm
                .state()
                .render_row_hud(0, Some(&retry), false, confirm_key)
            {
                let assets = self.sce_vm.state().asset_mgr().clone();
                if let Err(error) = self
                    .row
                    .as_mut()
                    .unwrap()
                    .retry(&assets, &self.scene_manager)
                {
                    log::warn!("PAL3 Row retry failed: {error:#}");
                }
            }
            return true;
        }
        let input = self.input_engine.borrow();
        let left = input.get_key_state(Key::Left).is_down();
        let right = input.get_key_state(Key::Right).is_down();
        drop(input);
        let assets = self.sce_vm.state().asset_mgr().clone();
        match self
            .row
            .as_mut()
            .unwrap()
            .update(&assets, &self.scene_manager, dt, left, right)
        {
            Ok(false) => {}
            Ok(true) => {
                let proc = self.sce_vm.state().row_proc().unwrap_or(0);
                self.leave_row();
                if proc > 0 {
                    self.sce_vm.call_proc(proc as u32);
                }
            }
            Err(error) => log::warn!("PAL3 Row stage update failed: {error:#}"),
        }
        if self.row.is_none() {
            return true;
        }
        if !self.sce_vm.global_state().debug_skip_combat()
            && let Some((count, palette, owner)) = self.row.as_mut().unwrap().poll_encounter()
        {
            match self.sce_vm.global_state_mut().request_ordinary_encounter(
                count,
                palette,
                crate::openpal3::combat::encounters::EncounterApproach::Normal,
                owner,
            ) {
                Ok(_) => {
                    self.update_combat_trial(0.);
                }
                Err(error) => log::warn!("PAL3 Row encounter failed: {error:?}"),
            }
        }
        let hp = self.row.as_ref().unwrap().hp();
        self.sce_vm.state().render_row_hud(hp, None, false, false);
        true
    }

    fn update_encampment(&mut self, dt: f32) -> bool {
        use crate::openpal3::encampment::{IntroPhase, ResultInput};
        let Some(arena) = &self.encampment else {
            return false;
        };
        if !arena.owns_current_scene(&self.scene_manager) {
            self.leave_encampment();
            return false;
        }
        let input = self.input_engine.borrow();
        let escape = input.get_key_state(Key::Escape).pressed();
        let enter = input.get_key_state(Key::Enter).pressed();
        let result = arena.phase().is_result();
        if escape && !result && arena.phase() != IntroPhase::Prompt {
            drop(input);
            self.leave_encampment();
            return false;
        }
        let reset = !result && input.get_key_state(Key::R).pressed();
        let intro_key = escape
            || enter
            || input.get_key_state(Key::Space).pressed()
            || input.get_key_state(Key::Tab).pressed();
        drop(input);
        let assets = self.sce_vm.state().asset_mgr().clone();
        let ui = self.ui.ui();
        let to_virtual = |pos: [f32; 2]| {
            crate::openpal3::ui_art::FittedViewport::new(ui.io().display_size)
                .map_or(pos, |vp| vp.screen_to_virtual(pos))
        };
        let click = ui
            .is_mouse_clicked(imgui::MouseButton::Left)
            .then(|| to_virtual(ui.io().mouse_pos));
        let arena = self.encampment.as_mut().unwrap();
        if reset {
            arena.reset();
        }
        arena.update_prompt(dt);
        if let Some(uploader) = &self.minigame_uploader {
            let status = self.sce_vm.state().status_renderer();
            arena.load_ui(
                &assets,
                uploader,
                Some(status.inner::<Pal3StatusRenderer>().atlas()),
            );
        }
        if let Some(textures) = self.ui.texture_resolver() {
            if let Err(error) = arena.draw(ui, &mut *textures.borrow_mut()) {
                log::warn!("Cannot draw PAL3 Encampment: {error:#}");
            }
        }
        if result {
            let input = ResultInput {
                enter,
                press: click,
                release: ui
                    .is_mouse_released(imgui::MouseButton::Left)
                    .then(|| to_virtual(ui.io().mouse_pos)),
            };
            let exit = arena.update_result(
                dt,
                input,
                &self.sce_vm.global_state().persistent_state(),
                &assets.stats_data(),
            );
            if exit {
                self.leave_encampment();
                return false;
            }
            return true;
        }
        // The native table handles its click after the pointer child advances.
        arena.wheel().update(dt);
        if intro_key
            || click.is_some_and(|pos| arena.phase() != IntroPhase::Remark || arena.remark_hit(pos))
        {
            arena.click_wheel();
        }
        if arena.wheel().awaiting_settlement() {
            use rand::Rng;
            let mut random = rand::thread_rng();
            let mut state = self.sce_vm.global_state_mut().persistent_state_mut();
            arena.settle(&mut state, &assets.stats_data(), &mut || {
                random.gen_range(0..5)
            });
        }
        true
    }

    fn update_ghost_hunt(&mut self, advance: bool, delta_sec: f32) {
        let arena = self.ghost_hunt.as_mut().unwrap();
        if !arena.owns_current_scene(&self.scene_manager) {
            self.leave_ghost_hunt();
            return;
        }
        let scene = arena.scene();
        scene.set_active(advance && !arena.shop_open);
        let counters = arena.round_counters();
        let ui = self.ui.ui();
        let escape = self
            .input_engine
            .borrow()
            .get_key_state(Key::Escape)
            .pressed();
        if let Some(result) = arena.result() {
            let input = ghost_hunt_result::ResultInput::from_imgui(ui, escape);
            let status = self.sce_vm.state().status_renderer();
            let status = status.inner::<Pal3StatusRenderer>();
            let dialog_bg = status.dialog_background();
            let action = self
                .ui
                .with_ui_host(|host| {
                    ghost_hunt_result::update_and_draw(
                        host,
                        status.atlas(),
                        dialog_bg.as_ref(),
                        status.note_sprites(),
                        status.bitmap_font(),
                        arena,
                        result,
                        input,
                        delta_sec,
                        advance,
                    )
                })
                .unwrap_or(ResultAction::Idle);
            if advance {
                let stats = self.sce_vm.state().asset_mgr().stats_data();
                let state = self.sce_vm.global_state_mut();
                state.update(delta_sec);
                match action {
                    ResultAction::Acknowledge => {
                        if arena.acknowledge_result(&mut state.persistent_state_mut(), &stats) {
                            self.leave_ghost_hunt();
                        }
                    }
                    ResultAction::Next => arena.next_round(),
                    ResultAction::Retry => arena.retry(),
                    ResultAction::Exit => self.leave_ghost_hunt(),
                    ResultAction::Idle => (),
                }
            }
            return;
        }
        let (held, money) = {
            let state = self.sce_vm.global_state().persistent_state();
            (
                SHOP_TOOLS.map(|item| (item, state.inventory().quantity(item).max(0))),
                state.money(),
            )
        };
        if arena.shop_open {
            let assets = self.sce_vm.state().asset_mgr().clone();
            let stats = assets.stats_data();
            let status = self.sce_vm.state().status_renderer();
            let status = status.inner::<Pal3StatusRenderer>();
            let dialog_bg = status.dialog_background();
            let shop_out = self
                .ui
                .with_ui_host(|host| {
                    super::super::ui::ghost_hunt_hud::draw_shop(
                        host,
                        status.atlas(),
                        dialog_bg.as_ref(),
                        &stats,
                        held,
                        money,
                        arena.shop_quantity,
                        escape,
                    )
                })
                .unwrap_or_default();
            if advance {
                arena.shop_quantity = shop_out.quantity;
                if shop_out.close {
                    arena.shop_open = false;
                } else if let Some(item) = shop_out.buy {
                    let state = self.sce_vm.global_state_mut();
                    if arena.buy_tool(
                        &assets,
                        &mut state.persistent_state_mut(),
                        item,
                        shop_out.quantity,
                    ) {
                        let _ = state.play_sound_with_count("wa001", 1);
                    }
                }
            }
            return;
        }
        let rotate_key = ui.is_key_pressed_no_repeat(imgui::Key::R);
        let status = self.sce_vm.state().status_renderer();
        let status = status.inner::<Pal3StatusRenderer>();
        let stats = self.sce_vm.state().asset_mgr().stats_data();
        let hud = self
            .ui
            .with_ui_host(|host| {
                super::super::ui::ghost_hunt_hud::draw_hud(
                    host,
                    status.atlas(),
                    arena,
                    &stats,
                    held,
                    money,
                    counters,
                    rotate_key,
                    escape,
                )
            })
            .unwrap_or_default();
        let start = hud.start;
        let undo = hud.undo;
        let shop = hud.shop;
        let use_tool = hud.use_tool;
        let selected_trap = hud.selected_trap;
        let facing = hud.trap_facing;
        let exit = hud.exit;
        let pointer_blocked = hud.pointer_captured || ui.io().want_capture_mouse;
        let style = MinimapStyle::GhostHunt;
        status.prepare_minimap(style);
        let (scn, view) = arena.minimap_view();
        let minimap_click = self
            .ui
            .with_ui_host(|ui_host| {
                status.render_minimap(ui_host, scn, None, view, style, pointer_blocked, delta_sec)
            })
            .unwrap_or(false);
        let scene_click =
            !pointer_blocked && !minimap_click && ui.is_mouse_clicked(imgui::MouseButton::Left);
        let (size, mouse) = (ui.io().display_size, ui.io().mouse_pos);
        if !advance {
            return;
        }
        self.sce_vm.global_state_mut().update(delta_sec);
        if let Some(scene) = self.scene_manager.scn_scene() {
            let scene = scene.inner::<super::super::scene::ScnScene>();
            scene.update_sky_effects(delta_sec);
            #[cfg(not(vita))]
            scene.update_scene_emitters(delta_sec, self.sce_vm.global_state_mut());
        }
        if exit {
            arena.refund_setup(&mut self.sce_vm.global_state_mut().persistent_state_mut());
            self.leave_ghost_hunt();
            return;
        }
        if shop && !arena.switch_running() {
            arena.shop_open = true;
            scene.set_active(false);
            return;
        }
        if start {
            if let Err(error) = arena.start(self.sce_vm.state().asset_mgr().clone()) {
                log::warn!("Cannot start PAL3A Ghost Hunt: {error:#}");
                arena.refund_setup(&mut self.sce_vm.global_state_mut().persistent_state_mut());
                self.leave_ghost_hunt();
            }
        } else if counters.is_none() {
            arena.selected_trap = selected_trap;
            arena.trap_facing = facing;
            if undo {
                arena.undo_trap(&mut self.sce_vm.global_state_mut().persistent_state_mut());
            } else if scene_click && let Some(cell) = arena.nav_cell_at_screen(size, mouse) {
                let assets = self.sce_vm.state().asset_mgr().clone();
                let mut persistent = self.sce_vm.global_state_mut().persistent_state_mut();
                arena.place_trap(&assets, &mut persistent, cell, selected_trap, facing);
            }
            let direction = get_moving_direction(self.input_engine.clone(), scene);
            arena.pan_setup(direction, delta_sec);
        } else {
            let direction = get_moving_direction(self.input_engine.clone(), scene);
            arena.update_player(direction, delta_sec);
            let clamp_triggered = arena.update_ghosts(delta_sec);
            let assets = self.sce_vm.state().asset_mgr().clone();
            let state = self.sce_vm.global_state_mut();
            if clamp_triggered {
                let _ = state.play_sound_with_count("wd047", 1);
            }
            let ended = arena.update_traps(delta_sec);
            for cue in arena.take_trap_cues() {
                if let Err(error) = state.play_sound_with_count(cue, 1) {
                    log::warn!("Cannot play PAL3A Ghost Hunt sound {cue}: {error}");
                }
            }
            if ended {
                arena.save_campaign_progress();
                let won = arena.result() == Some(GhostHuntResult::Won);
                let _ = state.play_sound_with_count(if won { "wa036" } else { "wa037" }, 1);
                if won && let Err(error) = arena.play_victory(&assets, &state.persistent_state()) {
                    log::warn!("Cannot present PAL3A Ghost Hunt victory weapon: {error:#}");
                }
                return;
            }
            if arena.switch_running() {
                return;
            }
            let defeated = arena.update_contact(delta_sec);
            if !defeated {
                let cue = {
                    let mut persistent = state.persistent_state_mut();
                    match use_tool {
                        Some(CLAMP_TOOL) => {
                            arena.place_clamp(&assets, persistent.inventory_mut());
                            None
                        }
                        Some(CURSE_TOOL) => {
                            arena.place_curse(&assets);
                            None
                        }
                        Some(item @ (PAPER_TOOL | FIRE_TOOL)) => {
                            arena.toggle_throw_aim(item);
                            None
                        }
                        Some(SHADOW_TOOL) => arena
                            .use_shadow_tool(persistent.inventory_mut())
                            .then_some("wd048"),
                        _ if scene_click && arena.aiming_tool().is_some() => arena
                            .nav_cell_at_screen(size, mouse)
                            .filter(|&cell| {
                                arena.throw_tool(&assets, persistent.inventory_mut(), cell)
                            })
                            .map(|_| "wd049"),
                        _ => None,
                    }
                };
                if let Some(cue) = cue {
                    let _ = state.play_sound_with_count(cue, 1);
                }
            }
            if defeated || arena.tick_countdown(delta_sec) {
                let _ = state.play_sound_with_count("wa037", 1);
            }
        }
    }

    fn leave_ghost_hunt(&mut self) {
        if let Some(arena) = self.ghost_hunt.take() {
            let restore_bgm = arena.owns_bgm;
            arena.leave(&self.scene_manager);
            if restore_bgm {
                self.sce_vm.global_state_mut().restore_adventure_bgm();
            }
        }
    }

    fn update_combat_trial(&mut self, delta_sec: f32) -> bool {
        let scene = self.scene_manager.scn_scene();
        let was_game_over = self.combat_trial.is_game_over();
        let owns_control = self.combat_trial.update(
            self.sce_vm.global_state_mut(),
            &self.scene_manager,
            self.ui.ui(),
            delta_sec,
        );
        if self.combat_trial.is_game_over() {
            if !was_game_over {
                self.sce_vm.state().status_renderer().set_game_over(true);
            } else {
                self.sce_vm.global_state_mut().update(delta_sec);
            }
            self.sce_vm
                .state()
                .render_game_over(if was_game_over { delta_sec } else { 0. });
        }
        if owns_control && let Some(scene) = scene {
            scene
                .inner::<crate::openpal3::scene::ScnScene>()
                .clear_ground_control();
        }
        owns_control
    }

    /// Native PAL3 `0x406ff0`: unlock `S_GAME_A` (`0xDBA250`), run global proc `99` (`0x63`),
    /// reset party roles to idle, select role 0 as leader, and enter timed Hide-and-Seek.
    fn start_hide_and_seek(&mut self, is_cover: bool) {
        let is_pal3 = self.sce_vm.state().asset_mgr().game() == crate::GameType::PAL3;
        self.sce_vm
            .global_state_mut()
            .persistent_state_mut()
            .unlock_minigame(MinigameKind::Mountain);
        if is_pal3 {
            record_minigame_unlock(MinigameKind::Mountain);
        }
        if let Some(scn) = self.scene_manager.scn_scene() {
            let scene = scn.inner::<crate::openpal3::scene::ScnScene>();
            for role_id in 0..=4 {
                if let Some(entity) = scene.get_role_entity(role_id)
                    && let Some(ctrl) = RoleController::get_role_controller(entity)
                {
                    ctrl.inner::<RoleController>().idle();
                }
            }
        }
        self.sce_vm.global_state_mut().set_role_controlled(0);
        self.sce_vm.call_proc(HideAndSeekSession::START_PROC);
        self.hide_and_seek = Some(HideAndSeekSession::new(is_cover));
        self.hide_and_seek_return_to_cover = false;
    }

    /// Native PAL3 `0x405690` / `0x4071c0` / `0x406000`: tick 60s countdown, check catch
    /// distance (`< 24.0`) against active party roles `1..=4`, dispatch ending global proc
    /// (`95`/`96` cover, `97`/`98` story + `53d1a0` wait registration + 4-tier reward table),
    /// and draw the native `"%03d"` countdown HUD.
    fn update_hide_and_seek(&mut self, delta_sec: f32) {
        let Some(mut session) = self.hide_and_seek.take() else {
            return;
        };
        if let Some(end_script) = session.end_script {
            let alive = self.sce_vm.state().context().is_instance_alive(end_script);
            if !alive {
                self.hide_and_seek_return_to_cover = true;
                return;
            }
            self.hide_and_seek = Some(session);
            return;
        }

        let (player_pos, targets) = if let Some(scn) = self.scene_manager.scn_scene() {
            let scene = scn.inner::<crate::openpal3::scene::ScnScene>();
            let player_pos = scene
                .get_role_entity(self.sce_vm.global_state().role_controlled())
                .map(|e| e.transform().borrow().position());
            let mut targets = Vec::new();
            for role_id in 1..=4 {
                if let Some(entity) = scene.get_role_entity(role_id)
                    && let Some(ctrl) = RoleController::get_role_controller(entity.clone())
                    && ctrl.inner::<RoleController>().is_active()
                {
                    targets.push((role_id as usize, entity.transform().borrow().position()));
                }
            }
            (player_pos, targets)
        } else {
            (None, Vec::new())
        };

        if let Some(outcome) = session.step(delta_sec, player_pos, &targets) {
            if let Some(scn) = self.scene_manager.scn_scene() {
                let scene = scn.inner::<crate::openpal3::scene::ScnScene>();
                for role_id in 0..=4 {
                    if let Some(entity) = scene.get_role_entity(role_id)
                        && let Some(ctrl) = RoleController::get_role_controller(entity)
                    {
                        ctrl.inner::<RoleController>().idle();
                    }
                }
            }
            let proc_id = session.end_proc(outcome);
            let state = self.sce_vm.state_mut();
            let (context, global_state) = state.context_and_global_mut();
            let spawned_id = context.spawn_instance(proc_id, true, global_state);
            if session.is_cover {
                session.end_script = spawned_id;
                self.hide_and_seek = Some(session);
                return;
            }
            if let Some(id) = spawned_id {
                self.encounter_waits.add_script(id);
            }
            if matches!(outcome, HideAndSeekOutcome::Caught(_)) {
                let wins = self
                    .sce_vm
                    .global_state()
                    .persistent_state()
                    .hide_and_seek_wins();
                if let Some(item_id) = HideAndSeekSession::story_reward_item(wins) {
                    let data = self.sce_vm.state().asset_mgr().stats_data();
                    let (notices, sound_count) = apply_pickup_rewards(
                        &mut self.sce_vm.global_state_mut().persistent_state_mut(),
                        &data,
                        vec![(item_id as i32, 0)],
                    );
                    self.sce_vm.state_mut().show_reward_notices(notices);
                    for _ in 0..sound_count {
                        self.play_mechanism_sound("wa006");
                    }
                }
                self.sce_vm
                    .global_state_mut()
                    .persistent_state_mut()
                    .increment_hide_and_seek_wins();
            }
            return;
        }

        // Native `0x405ffc..0x406154`: draw `"%03d"` remaining countdown at virtual (690, 32).
        let remaining = session.remaining_seconds();
        self.sce_vm
            .state()
            .render_hide_and_seek_hud(remaining, session.elapsed);
        self.hide_and_seek = Some(session);
    }

    fn start_appraisal(&mut self, is_cover: bool) {
        use common::store_ext::StoreExt2;
        let assets = self.sce_vm.state().asset_mgr().clone();
        let dft_text = assets
            .vfs()
            .read_to_end_from_gbk("/basedata/basedata/SubGame/Appraise/Exhibit/Appraise.dft")
            .or_else(|_| {
                assets
                    .vfs()
                    .read_to_end_from_gbk("/SubGame/Appraise/Exhibit/Appraise.dft")
            })
            .unwrap_or_default();
        let exhibit_notes = parse_appraise_dft(&dft_text);
        let stats = assets.stats_data();
        let antique_info: Vec<(String, String, String)> = APPRAISAL_PAIRS
            .iter()
            .map(|&(genuine_id, fake_id)| {
                let genuine = stats.item(genuine_id);
                let fake = stats.item(fake_id);
                let name = genuine
                    .map(|i| i.name.clone())
                    .unwrap_or_else(|| format!("古董#{genuine_id}"));
                let g_desc = genuine.map(|i| i.description.clone()).unwrap_or_default();
                let f_desc = fake.map(|i| i.description.clone()).unwrap_or_default();
                (name, g_desc, f_desc)
            })
            .collect();
        let mut genuine_on_right = [false; 5];
        for slot in &mut genuine_on_right {
            *slot = rand::random::<bool>();
        }
        if is_cover {
            self.sce_vm
                .global_state_mut()
                .persistent_state_mut()
                .unlock_minigame(MinigameKind::Appraisal);
            record_minigame_unlock(MinigameKind::Appraisal);
        }
        self.sce_vm.state_mut().set_appraisal_active(true);
        self.appraisal_return_to_cover = false;
        self.appraisal_art = self.minigame_uploader.as_ref().map(|uploader| {
            let status = self.sce_vm.state().status_renderer();
            crate::openpal3::appraisal_art::AppraisalArt::load(
                &assets,
                uploader,
                status.inner::<Pal3StatusRenderer>().atlas(),
            )
        });
        self.appraisal = Some(
            AppraisalSession::new(is_cover, genuine_on_right, exhibit_notes, antique_info)
                .with_result_language(assets.vfs()),
        );
    }

    fn update_appraisal(&mut self, delta_sec: f32) -> bool {
        use crate::openpal3::appraisal_art::{AppraisalLayout, verdict_acknowledged};
        use crate::openpal3::minigames::APPRAISAL_MAX_MAGNIFIERS;

        let Some(mut session) = self.appraisal.take() else {
            return false;
        };
        session.tick(delta_sec);
        let study_note_armed = matches!(session.phase(), AppraisalPhase::Exhibit)
            && session
                .study_note
                .as_mut()
                .is_some_and(|note| note.update(delta_sec, Instant::now()));
        let verdict_open = matches!(session.phase(), AppraisalPhase::Verdict { .. });
        let verdict_armed = verdict_open && session.verdict_note.update(delta_sec, Instant::now());
        if matches!(session.phase(), AppraisalPhase::Finished { .. }) {
            session.result_note.update(delta_sec);
        }
        #[cfg(any(vulkan, wgpu_web))]
        match session.phase() {
            AppraisalPhase::Exhibit => self.appraisal_preview.advance_study_gallery_spin(delta_sec),
            AppraisalPhase::Doing | AppraisalPhase::Verdict { .. } => {
                self.appraisal_preview.advance_comparison_spin(delta_sec);
            }
            _ => {}
        }

        let mut close_won: Option<bool> = None;
        let mut accepted_story_intro = false;
        let ui = self.ui.ui();
        let textures = self.ui.texture_resolver();
        let layout = AppraisalLayout::fit(ui.io().display_size);
        if layout.scale <= 0. {
            self.appraisal = Some(session);
            return true;
        }
        ui.get_background_draw_list()
            .add_rect(
                [0., 0.],
                ui.io().display_size,
                [0., 0., 0., appraisal_art::BACKDROP_DIM_ALPHA],
            )
            .filled(true)
            .build();
        let art = self.appraisal_art.as_ref().zip(textures.as_ref());
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        ui.window("鉴宝小游戏")
            .title_bar(false)
            .draw_background(false)
            .movable(false)
            .resizable(false)
            .scroll_bar(false)
            .scrollable(false)
            .save_settings(false)
            .position(layout.origin, imgui::Condition::Always)
            .size(layout.size([800., 600.]), imgui::Condition::Always)
            .build(|| {
                let base_font_size = ui.current_font_size();
                ui.set_window_font_scale(layout.retail_font_scale(base_font_size));
                match session.phase() {
                    AppraisalPhase::IntroPrompt => {
                        if let Some((art, textures)) = art {
                            art.draw_intro_backdrop(ui, &mut *textures.borrow_mut(), layout);
                        } else {
                            layout.panel(ui, appraisal_art::INTRO_DIALOG_RECT);
                        }
                        let [tx, ty, tw, _] = appraisal_art::INTRO_TEXT_RECT;
                        layout.place(ui, [tx + 8., ty + 18.]);
                        {
                            let _color = ui.push_style_color(
                                imgui::StyleColor::Text,
                                appraisal_art::STUDY_ZOOM_TITLE_COLOR,
                            );
                            let _wrap =
                                ui.push_text_wrap_pos_with_pos((tx + tw - 8.) * layout.scale);
                            ui.text_wrapped(session.intro_prompt_text());
                        }
                        let yes = art
                            .map(|(art, textures)| art.yes_textures(&mut *textures.borrow_mut()))
                            .unwrap_or([None; 3]);
                        let no = art
                            .map(|(art, textures)| art.no_textures(&mut *textures.borrow_mut()))
                            .unwrap_or([None; 3]);
                        if layout.button(ui, "开始鉴定", yes, false, appraisal_art::INTRO_YES_RECT)
                        {
                            session.answer_intro(true);
                            accepted_story_intro = true;
                        }
                        if layout.button(ui, "取消", no, false, appraisal_art::INTRO_NO_RECT) {
                            session.answer_intro(false);
                            close_won = Some(false);
                        }
                    }
                    AppraisalPhase::Exhibit => {
                        if let Some((art, textures)) = art {
                            art.draw_backdrop(ui, &mut *textures.borrow_mut(), layout, true);
                        } else {
                            layout.panel(ui, [86., 34., 626., 566.]);
                        }
                        #[cfg(any(vulkan, wgpu_web))]
                        let study_zoomed = self.appraisal_preview.is_study_zoomed();
                        #[cfg(not(any(vulkan, wgpu_web)))]
                        let study_zoomed = false;
                        if study_zoomed && let Some((art, textures)) = art {
                            art.draw_study_zoom_backdrop(ui, &mut *textures.borrow_mut(), layout);
                        }
                        let sel = session.selected_exhibit();
                        #[cfg(any(vulkan, wgpu_web))]
                        let has_model =
                            self.sce_vm
                                .global_state()
                                .rendering_engine()
                                .is_some_and(|renderer| {
                                    self.appraisal_preview.draw_study(
                                        ui,
                                        self.sce_vm.state().asset_mgr(),
                                        &mut *renderer.borrow_mut(),
                                        sel,
                                        layout,
                                    )
                                });
                        #[cfg(not(any(vulkan, wgpu_web)))]
                        let has_model = false;
                        let note_open = session.study_note.is_some();
                        let hovered_slot = (!study_zoomed && !note_open)
                            .then(|| appraisal_art::study_hover_slot(layout, ui.io().mouse_pos))
                            .flatten();
                        let remark_slot = if study_zoomed {
                            Some(sel)
                        } else if has_model {
                            hovered_slot
                        } else {
                            Some(sel)
                        };
                        if let Some(slot) = remark_slot {
                            let (r_name, _, _) = session.antique_info(slot);
                            let note = session.exhibit_note(slot);
                            let [rx, ry, rw, _] = appraisal_art::STUDY_REMARK_RECT;
                            layout.place(ui, [rx, ry]);
                            let _color = ui.push_style_color(
                                imgui::StyleColor::Text,
                                appraisal_art::STUDY_REMARK_COLOR,
                            );
                            let _wrap = ui.push_text_wrap_pos_with_pos((rx + rw) * layout.scale);
                            if note.is_empty() {
                                ui.text_wrapped(r_name);
                            } else {
                                ui.text_wrapped(format!("{r_name}\n{note}"));
                            }
                        }
                        if study_zoomed {
                            let (z_name, _, _) = session.antique_info(sel);
                            layout.draw_centered_cyan_title(
                                ui,
                                appraisal_art::STUDY_ZOOM_TITLE_RECT,
                                z_name,
                            );
                        }
                        if !has_model {
                            for idx in 0..APPRAISAL_PAIRS.len() {
                                layout.place(ui, [107., 172. + 48. * idx as f32]);
                                let (name, _, _) = session.antique_info(idx);
                                let label = format!("{}. {name}", idx + 1);
                                if ui
                                    .selectable_config(&label)
                                    .selected(session.selected_exhibit() == idx)
                                    .size(layout.size([164., 32.]))
                                    .build()
                                {
                                    session.select_exhibit(idx);
                                }
                            }
                            let (name, g_desc, _) = session.antique_info(sel);
                            layout.place(ui, [310., 180.]);
                            ui.text(format!("真品：{name}"));
                            let _wrap = ui.push_text_wrap_pos_with_pos(680. * layout.scale);
                            ui.text_wrapped(g_desc);
                        }
                        if let Some(note) = &session.study_note {
                            let (panel, show_text) = note.panel_in(appraisal_art::STUDY_NOTE_FRAME);
                            let framed = art.is_some_and(|(art, textures)| {
                                art.draw_note_frame(ui, &mut *textures.borrow_mut(), layout, panel)
                            });
                            if !framed {
                                layout.panel(ui, panel);
                            }
                            if show_text {
                                let [nx, ny, nw, _] = appraisal_art::STUDY_NOTE_FRAME;
                                layout.place(ui, [nx + 12., ny + 14.]);
                                let _color = ui.push_style_color(
                                    imgui::StyleColor::Text,
                                    appraisal_art::STUDY_ZOOM_TITLE_COLOR,
                                );
                                let _wrap =
                                    ui.push_text_wrap_pos_with_pos((nx + nw - 12.) * layout.scale);
                                ui.text_wrapped(session.study_note_text());
                            }
                            if verdict_acknowledged(ui, study_note_armed) {
                                session.study_note = None;
                            }
                        } else {
                            let start = art
                                .map(|(art, textures)| {
                                    art.start_textures(&mut *textures.borrow_mut())
                                })
                                .unwrap_or([None; 3]);
                            let do_clicked = (study_zoomed || !has_model)
                                && layout.button(
                                    ui,
                                    "开始鉴宝",
                                    start,
                                    false,
                                    [338., 556., 116., 26.],
                                );
                            if do_clicked {
                                session.start_doing();
                            } else {
                                #[cfg(any(vulkan, wgpu_web))]
                                if let Some(slot) =
                                    self.appraisal_preview.study_pointer_input(ui, layout)
                                {
                                    session.select_exhibit(slot);
                                }
                            }
                        }
                    }
                    AppraisalPhase::Doing | AppraisalPhase::Verdict { .. } => {
                        #[cfg(any(vulkan, wgpu_web))]
                        let mut draw_exhibits =
                            |ui: &imgui::Ui, ids: &[u32; 2], zoom, targeting| {
                                let Some(renderer) = self.sce_vm.global_state().rendering_engine()
                                else {
                                    return (false, None);
                                };
                                let drawn = self.appraisal_preview.draw(
                                    ui,
                                    self.sce_vm.state().asset_mgr(),
                                    &mut *renderer.borrow_mut(),
                                    ids,
                                    layout,
                                    zoom,
                                );
                                let target = self.appraisal_preview.comparison_target_click(
                                    ui,
                                    layout,
                                    targeting && drawn,
                                );
                                (drawn, target)
                            };
                        #[cfg(not(any(vulkan, wgpu_web)))]
                        let draw_exhibits =
                            |_: &imgui::Ui, _: &[u32; 2], _: Option<(bool, u32)>, _: bool| {
                                (false, None)
                            };
                        let armed = session.armed_magnifier();
                        let modal_open = verdict_open || session.magnified_side().is_some();
                        let queue_locked = modal_open || armed.is_some();
                        if let Some((art, textures)) = art {
                            let mut textures = textures.borrow_mut();
                            art.draw_backdrop(ui, &mut *textures, layout, false);
                            art.draw_timer(ui, &mut *textures, layout, session.remaining_sec());
                        } else {
                            layout.panel(ui, [90., 32., 624., 566.]);
                        }
                        for (idx, completed) in session.completed().into_iter().enumerate() {
                            let selected = idx == session.current_round();
                            let _disabled = ui.begin_disabled(queue_locked || completed);
                            let ids = art
                                .map(|(art, textures)| {
                                    art.queue_textures(&mut *textures.borrow_mut(), completed)
                                })
                                .unwrap_or([None; 3]);
                            let label = if ids[0].is_some() {
                                format!("{}##{}", session.antique_info(idx).0, idx)
                            } else if selected {
                                format!("[{}]", idx + 1)
                            } else {
                                (idx + 1).to_string()
                            };
                            if layout.button(
                                ui,
                                &label,
                                ids,
                                selected && !completed,
                                [120. + 40. * idx as f32, 162., 40., 46.],
                            ) {
                                session.select_round(idx, rand::random());
                            }
                        }
                        let round = session.current_round();
                        layout.draw_timer_digits(ui, session.remaining_sec(), |digit| {
                            art.and_then(|(art, textures)| {
                                art.digit_texture(&mut *textures.borrow_mut(), digit)
                            })
                        });
                        for slot in 0..APPRAISAL_MAX_MAGNIFIERS {
                            let available = slot < session.magnifiers_left();
                            let ids = art
                                .map(|(art, textures)| {
                                    art.stock_textures(&mut *textures.borrow_mut(), available)
                                })
                                .unwrap_or([None; 3]);
                            let rect = [
                                appraisal_art::MAGNIFIER_SLOT_X0
                                    + appraisal_art::MAGNIFIER_SLOT_PITCH * slot as f32,
                                146.,
                                45.,
                                64.,
                            ];
                            let label = format!("放大镜##{slot}");
                            if armed == Some(slot) {
                                continue;
                            }
                            let _disabled = ui.begin_disabled(queue_locked || !available);
                            if layout.button(ui, &label, ids, false, rect) {
                                session.arm_magnifier(slot);
                            }
                        }
                        layout.draw_centered_cyan_title(
                            ui,
                            appraisal_art::DO_TITLE_RECT,
                            session.antique_info(round).0,
                        );
                        let right_is_genuine = session.genuine_on_right(round);
                        let (genuine, fake) = APPRAISAL_PAIRS[round];
                        let ids = if right_is_genuine {
                            [fake, genuine]
                        } else {
                            [genuine, fake]
                        };
                        let targeting = armed.is_some() && !modal_open;
                        let (has_models, target) = draw_exhibits(ui, &ids, None, targeting);
                        if !has_models {
                            for (index, [x, y, ..]) in
                                AppraisalLayout::COMPARISON_EXHIBITS.into_iter().enumerate()
                            {
                                layout.place(ui, [x + 24., y + 24.]);
                                ui.text(if index == 0 {
                                    "左侧展品"
                                } else {
                                    "右侧展品"
                                });
                            }
                        }
                        if targeting {
                            if let Some(right) = target {
                                session.use_magnifier(right);
                            }
                            if ui.is_key_pressed(imgui::Key::Escape)
                                || ui.is_mouse_clicked(imgui::MouseButton::Right)
                                || ui.is_mouse_released(imgui::MouseButton::Left)
                            {
                                session.cancel_magnifier_selection();
                            }
                            if session.armed_magnifier().is_some() {
                                let [x, y] = ui.io().mouse_pos;
                                let [w, h] = layout.size([45., 64.]);
                                let list = ui.get_foreground_draw_list();
                                if let Some(sprite) = art.and_then(|(art, textures)| {
                                    art.stock_textures(&mut *textures.borrow_mut(), true)[0]
                                }) {
                                    let (uv_min, uv_max) = sprite.uvs_for_rect([45., 64.]);
                                    list.add_image(
                                        sprite.id,
                                        [x - w / 2., y - h / 2.],
                                        [x + w / 2., y + h / 2.],
                                    )
                                    .uv_min(uv_min)
                                    .uv_max(uv_max)
                                    .build();
                                } else {
                                    list.add_text([x + 12., y + 12.], [1.; 4], "选择展品");
                                }
                            }
                        }
                        let disabled = ui.begin_disabled(queue_locked);
                        let confirm = art
                            .map(|(art, textures)| art.yes_textures(&mut *textures.borrow_mut()))
                            .unwrap_or([None; 3]);
                        let side = art
                            .map(|(art, textures)| art.side_textures(&mut *textures.borrow_mut()))
                            .unwrap_or([None; 3]);
                        let sel = session.selected_right();
                        for (right, x, label) in
                            [(false, 213., "选择左侧"), (true, 507., "选择右侧")]
                        {
                            if layout.button(
                                ui,
                                label,
                                side,
                                sel == Some(right),
                                [x, 548., 94., 20.],
                            ) {
                                session.set_selected_right(right);
                            }
                        }
                        if let Some(pick_right) = session.selected_right()
                            && layout.button(ui, "确认鉴定", confirm, false, [358., 573., 90., 25.])
                        {
                            session.submit_choice(pick_right);
                        }
                        disabled.end();
                        if let AppraisalPhase::Verdict { correct } = session.phase() {
                            let (panel, show_label) = session.verdict_note.panel();
                            let framed = art.is_some_and(|(art, textures)| {
                                art.draw_note_frame(ui, &mut *textures.borrow_mut(), layout, panel)
                            });
                            if !framed {
                                layout.panel(ui, panel);
                            }
                            if show_label {
                                layout.draw_verdict_text(ui, session.verdict_text(correct));
                            }
                            if !correct {
                                let [rx, ry, rw, _] = appraisal_art::DO_REMARK_RECT;
                                layout.place(ui, [rx, ry]);
                                let _color = ui.push_style_color(
                                    imgui::StyleColor::Text,
                                    appraisal_art::STUDY_REMARK_COLOR,
                                );
                                let _wrap =
                                    ui.push_text_wrap_pos_with_pos((rx + rw) * layout.scale);
                                ui.text_wrapped(session.exhibit_note(round));
                            }
                            if verdict_acknowledged(ui, verdict_armed) {
                                session.acknowledge_verdict(rand::random());
                            }
                        }
                        if let Some(right) = session.magnified_side() {
                            let rect = [90., 136., 626., 467.];
                            let backdrop = art.and_then(|(art, textures)| {
                                art.magnifier_texture(&mut *textures.borrow_mut())
                            });
                            if let Some(backdrop) = backdrop {
                                layout.sprite(ui, backdrop, rect);
                            } else {
                                layout.panel(ui, rect);
                            }
                            layout.draw_centered_cyan_title(
                                ui,
                                appraisal_art::DO_ZOOM_TITLE_RECT,
                                session.antique_info(round).0,
                            );
                            let magnified = Some((right, session.magnifiers_left()));
                            if !draw_exhibits(ui, &ids, magnified, false).0 {
                                let (_, g_desc, f_desc) = session.antique_info(round);
                                layout.place(ui, [203., 210.]);
                                let _wrap = ui.push_text_wrap_pos_with_pos(603. * layout.scale);
                                ui.text_wrapped(if right == right_is_genuine {
                                    g_desc
                                } else {
                                    f_desc
                                });
                            }
                            if ui.is_mouse_clicked(imgui::MouseButton::Right)
                                || ui.is_key_pressed(imgui::Key::Escape)
                            {
                                session.close_magnifier();
                            }
                        }
                    }
                    AppraisalPhase::Finished { won } => {
                        let passed_count = session.passed().iter().filter(|&&p| p).count();
                        let (top, bottom) = if session.is_cover_mode() {
                            (200., 400.)
                        } else {
                            (150., 350. + 20. * passed_count as f32)
                        };
                        let rect = [278., top, 256., bottom - top];
                        let (panel, show_text) = session.result_note.panel(rect);
                        let framed = art.is_some_and(|(art, textures)| {
                            art.draw_note_frame(ui, &mut *textures.borrow_mut(), layout, panel)
                        });
                        if !framed {
                            layout.panel(ui, panel);
                        }
                        if show_text {
                            layout.draw_result_text(ui, rect, &session.result_text());
                            layout.place(ui, [rect[0], rect[1]]);
                            if ui.invisible_button(
                                "##appraisal_result_close",
                                layout.size([rect[2], rect[3]]),
                            ) {
                                close_won = Some(won);
                            }
                        }
                    }
                }
                ui.set_window_font_scale(1.);
            });

        if accepted_story_intro {
            {
                let mut ps = self.sce_vm.global_state_mut().persistent_state_mut();
                ps.set_appraisal_attempted(true);
                ps.unlock_minigame(MinigameKind::Appraisal);
            }
            record_minigame_unlock(MinigameKind::Appraisal);
        }

        if let Some(won) = close_won {
            self.sce_vm
                .global_state_mut()
                .persistent_state_mut()
                .set_appraisal_won(won);
            let rewards = session.earned_story_reward_items();
            if !rewards.is_empty() {
                let data = self.sce_vm.state().asset_mgr().stats_data();
                let pairs: Vec<(i32, i32)> = rewards.into_iter().map(|id| (id as i32, 0)).collect();
                let (notices, sound_count) = apply_pickup_rewards(
                    &mut self.sce_vm.global_state_mut().persistent_state_mut(),
                    &data,
                    pairs,
                );
                self.sce_vm.state_mut().show_reward_notices(notices);
                for _ in 0..sound_count {
                    self.play_mechanism_sound("wa006");
                }
            }
            self.sce_vm.state_mut().set_appraisal_active(false);
            self.appraisal_art = None;
            #[cfg(any(vulkan, wgpu_web))]
            {
                self.appraisal_preview = Default::default();
            }
            if session.is_cover_mode() {
                self.appraisal_return_to_cover = true;
            }
            return true;
        }

        self.appraisal = Some(session);
        true
    }

    /// Native PAL3 `SkeeMgr::Create` (`0x52f269`, state `11`, opcodes `107`/`129`):
    /// unlocks `S_GAME_C` (`0xdba252`), initializes 59s countdown + 6 obstacles +
    /// 3 treasures `[6019, 6029, 6017]`.
    fn start_skiing(&mut self, is_cover: bool, after_proc_id: Option<u32>) {
        self.sce_vm
            .global_state_mut()
            .persistent_state_mut()
            .unlock_minigame(MinigameKind::Skiing);
        record_minigame_unlock(MinigameKind::Skiing);

        let stats = self.sce_vm.state().asset_mgr().stats_data();
        let mut names: [String; 3] = [String::new(), String::new(), String::new()];
        let mut owned = [false; 3];
        {
            let ps = self.sce_vm.global_state().persistent_state();
            for (i, &item_id) in SKIING_TREASURE_IDS.iter().enumerate() {
                names[i] = stats
                    .item(item_id)
                    .map(|it| it.name.clone())
                    .unwrap_or_else(|| format!("宝物#{item_id}"));
                owned[i] = ps.inventory().contains(item_id);
            }
        }

        self.sce_vm.state_mut().set_skiing_active(true);
        self.skiing_return_to_cover = false;
        let session = SkiingSession::new(is_cover, after_proc_id, names, owned);
        let course = match SkiingCourse::enter(
            self.sce_vm.state().asset_mgr(),
            &self.scene_manager,
            &session,
        ) {
            Ok(mut course) => {
                if let Some(uploader) = &self.minigame_uploader {
                    course.install_hud(self.sce_vm.state().asset_mgr(), uploader);
                }
                Some(course)
            }
            Err(error) => {
                log::warn!("Cannot load PAL3 Skiing course; using the text view: {error:#}");
                None
            }
        };
        let presentation = SkiingPresentation::load(
            self.sce_vm.state().asset_mgr(),
            self.minigame_uploader.as_ref(),
        );
        self.skiing = Some((session, course, presentation));
    }

    fn update_skiing(&mut self, delta_sec: f32) -> bool {
        use crate::openpal3::skiing::{collected_treasures, pickup_feedback};

        let Some((mut session, mut course, mut presentation)) = self.skiing.take() else {
            return false;
        };
        if course
            .as_ref()
            .is_some_and(|course| !course.owns_current_scene(&self.scene_manager))
        {
            self.sce_vm.state_mut().set_skiing_active(false);
            return false;
        }

        let collected_before = collected_treasures(&session);
        let previous_time = session.remaining_sec();
        if let Some(course) = &mut course {
            course.sample_frame(delta_sec);
        }
        let advance_race = presentation.update_intro(delta_sec, &*self.input_engine.borrow());
        if advance_race && session.phase() == SkiingPhase::Running {
            let input = self.input_engine.borrow();
            let steer = (if input.get_key_state(Key::D).is_down()
                || input.get_key_state(Key::Right).is_down()
            {
                1.0
            } else {
                0.0
            }) - (if input.get_key_state(Key::A).is_down()
                || input.get_key_state(Key::Left).is_down()
            {
                1.0
            } else {
                0.0
            });
            let accel = (if input.get_key_state(Key::W).is_down()
                || input.get_key_state(Key::Up).is_down()
                || input
                    .get_mouse_button_state(radiance::input::MouseButton::Right)
                    .is_down()
            {
                1.0
            } else {
                0.0
            }) - (if input.get_key_state(Key::S).is_down()
                || input.get_key_state(Key::Down).is_down()
            {
                1.0
            } else {
                0.0
            });
            let jump = input.get_key_state(Key::Space).pressed()
                || input
                    .get_mouse_button_state(radiance::input::MouseButton::Left)
                    .pressed();
            let controls = SkiingInput { steer, accel, jump };
            if let Some(course) = &course {
                course.tick(&mut session, delta_sec, controls);
            } else {
                session.tick(delta_sec, controls);
            }
        }

        let ui = self.ui.ui();
        let running = session.phase() == SkiingPhase::Running;
        let mut close_now = presentation.update_result(
            delta_sec,
            &*self.input_engine.borrow(),
            self.sce_vm.state().asset_mgr(),
            &session,
            previous_time,
            course.as_ref(),
        );
        if let Some(course) = &mut course {
            if !close_now {
                course.advance_treasure_spin();
            }
            course.update_with_finish(&session, presentation.finish_coast());
        }
        let frozen_time = presentation.frozen_hud_time();
        let show_course = course.is_some() && running;
        let has_hud = (show_course || frozen_time.is_some())
            && course
                .as_mut()
                .zip(self.ui.texture_resolver())
                .is_some_and(|(course, textures)| {
                    course.draw_hud(
                        ui,
                        &mut *textures.borrow_mut(),
                        &session,
                        presentation.countdown_started(),
                        frozen_time,
                    )
                });
        if let Some(textures) = self.ui.texture_resolver() {
            presentation.draw(ui, Some(&mut *textures.borrow_mut()));
        } else {
            presentation.draw(ui, None);
        }
        if !advance_race {
            self.sce_vm
                .state_mut()
                .render_skiing_pickup_notices(Vec::new(), delta_sec);
            self.skiing = Some((session, course, presentation));
            return true;
        }
        if running && show_course && has_hud {
            // Retail Skiing renders only the native SkeeTimeBk/Number/sb0..1 HUD and pickup
            // notices during active 3D play (no overlay window). Allow Escape to abort.
            if self
                .input_engine
                .borrow()
                .get_key_state(Key::Escape)
                .pressed()
            {
                close_now = true;
            }
        } else if running {
            let [disp_w, disp_h] = ui.io().display_size;
            let win_w = 560.0_f32.min((disp_w - 40.0).max(320.0));
            let win_h = 360.0_f32.min((disp_h - 40.0).max(260.0));
            let (position, size) = if show_course {
                let controls_h = 112.;
                (
                    [12., (disp_h - controls_h - 12.).max(0.)],
                    [win_w, controls_h],
                )
            } else {
                (
                    [(disp_w - win_w) * 0.5, (disp_h - win_h) * 0.5],
                    [win_w, win_h],
                )
            };
            ui.window("冰风谷滑雪")
                .position(position, imgui::Condition::Always)
                .size(size, imgui::Condition::Always)
                .collapsible(false)
                .resizable(false)
                .build(|| {
                    if show_course {
                        ui.text(format!(
                            "剩余时间: {:02} 秒 | 宝物: {}/{}",
                            session.remaining_whole_sec(),
                            session.collected_count(),
                            session.treasures().len()
                        ));
                        ui.text("左键/Space 跳跃 · 半程后右键/W 加速");
                        close_now = ui.button("放弃滑行");
                        return;
                    }
                    ui.text(format!(
                        "剩余时间: {:02} 秒 | 进度: {:3.0}% | 速度: {:.0} | 雪球距离: {:.0}",
                        session.remaining_whole_sec(),
                        session.progress() * 100.0,
                        session.player_speed(),
                        session.snowball_gap(),
                    ));
                    ui.text(format!(
                        "已拾宝物: {}/{} | 操作: A/D 左右转向, W/S 加速减速, Space 跳跃",
                        session.collected_count(),
                        session.treasures().len(),
                    ));
                    ui.separator();

                    imgui::ProgressBar::new(session.progress())
                        .size([-1.0, 18.0])
                        .overlay_text(format!(
                            "{:.0} / {:.0}",
                            session.player_distance(),
                            SKIING_COURSE_LENGTH
                        ))
                        .build(ui);
                    ui.text(format!(
                        "当前滑道位置: {:.2} (-1左 ~ +1右) | 跳跃高度: {:.2}",
                        session.player_lane(),
                        session.jump_height()
                    ));
                    ui.separator();
                    ui.text("前方障碍 / 宝物:");
                    let d = session.player_distance();
                    for obs in session.obstacles() {
                        let rel = obs.distance - d;
                        if !obs.hit && rel > -10.0 && rel < 220.0 {
                            ui.text_colored(
                                [1.0, 0.45, 0.35, 1.0],
                                format!("  [障碍] 距离 {:4.0} | 滑道 {:+.2}", rel, obs.lane),
                            );
                        }
                    }
                    for tr in session.treasures() {
                        let rel = tr.distance - d;
                        if !tr.collected && !tr.already_owned && rel > -10.0 && rel < 260.0 {
                            ui.text_colored(
                                [1.0, 0.88, 0.3, 1.0],
                                format!(
                                    "  [宝物] {} 距离 {:4.0} | 滑道 {:+.2}",
                                    tr.name, rel, tr.lane
                                ),
                            );
                        }
                    }
                    ui.separator();
                    if ui.button("放弃滑行") {
                        close_now = true;
                    }
                });
        }

        let (notices, cues) =
            pickup_feedback(self.sce_vm.state().asset_mgr(), &session, collected_before);
        self.sce_vm
            .state_mut()
            .render_skiing_pickup_notices(notices, delta_sec);
        for cue in cues {
            if let Err(error) = self.sce_vm.global_state_mut().play_sound_with_count(cue, 1) {
                log::warn!("Cannot play PAL3 Skiing pickup cue {cue}: {error}");
            }
        }

        if close_now {
            if let Some(course) = course {
                course.leave(&self.scene_manager);
            }
            let rewards = session.earned_story_reward_items();
            if !rewards.is_empty() {
                let data = self.sce_vm.state().asset_mgr().stats_data();
                let pairs: Vec<(i32, i32)> = rewards.into_iter().map(|id| (id as i32, 0)).collect();
                let (notices, _) = apply_pickup_rewards(
                    &mut self.sce_vm.global_state_mut().persistent_state_mut(),
                    &data,
                    pairs,
                );
                self.sce_vm.state_mut().show_reward_notices(notices);
            }
            self.sce_vm.state_mut().set_skiing_active(false);
            if session.is_cover_mode() {
                self.skiing_return_to_cover = true;
            } else if let Some(proc_id) = session.after_proc_id() {
                if proc_id > 0 {
                    let _ = self.sce_vm.call_proc(proc_id);
                }
            }
            return true;
        }

        self.skiing = Some((session, course, presentation));
        true
    }

    fn create_scene(&mut self, deferred: bool) {
        let (name, sub_name, type37_global_switch, q01_unlocked) = {
            let state = self.sce_vm.global_state().persistent_state();
            (
                state.scene_name().unwrap(),
                state.sub_scene_name().unwrap(),
                state.type37_global_switch(),
                state.q01_unlocked(),
            )
        };
        let assets = self.sce_vm.state().asset_mgr();
        let scene = assets.load_adventure_scn(&name, &sub_name, deferred, q01_unlocked);
        if let Some(component) = scene
            .get_component(crate::openpal3::comdef::IScnSceneComponent::uuid())
            .and_then(|c| c.query_interface::<crate::openpal3::comdef::IScnSceneComponent>())
        {
            component
                .inner::<crate::openpal3::scene::ScnScene>()
                .set_type37_global_switch(Some(type37_global_switch.unwrap_or(true)));
        }
        self.scene_manager.unload_all_scenes();
        self.scene_manager.push_scene(scene);
        self.latch_scene_movement();
    }

    fn latch_scene_movement(&mut self) {
        if self.sce_vm.state().asset_mgr().game().is_pal3_family() {
            self.standing_idle.clear_elapsed();
            self.field_mouse = FieldMouseMovement::default();
            self.scene_movement_gate
                .latch(MovementInput::sample(&*self.input_engine.borrow()));
        }
    }

    fn field_movement_input(&self) -> MovementInput {
        self.scene_movement_gate
            .filter(MovementInput::sample(&*self.input_engine.borrow()))
    }

    fn update_field_script(&mut self, delta_sec: f32) {
        let previous = self.scene_manager.scn_scene();
        self.sce_vm.update(delta_sec);
        if let Some(current) = self.scene_manager.scn_scene()
            && previous
                .as_ref()
                .is_none_or(|scene| scene.ptr_value() != current.ptr_value())
        {
            self.latch_scene_movement();
        }
    }

    fn restore_scene(&mut self) {
        let component = self.scene_manager.scn_scene().unwrap();
        let scn = component.inner::<crate::openpal3::scene::ScnScene>();
        let excluded = self.sce_vm.state_mut().take_objects_not_to_restore();
        let global_state = self.sce_vm.global_state_mut();
        scn.restore_mechanisms_excluding(&global_state.persistent_state(), &excluded);
        scn.restore_monster_presence(&global_state.persistent_state());
        if let Err(error) = scn.restore_role_presence(&global_state.persistent_state()) {
            log::warn!("Cannot restore scene role presence: {error:#}");
        }
        if let Some(mode) = global_state.persistent_state().hy_mode() {
            scn.apply_hy_mode(mode, global_state.persistent_state().hy_work());
        }
        scn.bind_role_presence(&mut global_state.persistent_state_mut());
        let role_entity = scn
            .get_role_entity(global_state.role_controlled())
            .unwrap_or_else(|| {
                global_state.set_role_controlled(0);
                scn.get_role_entity(0).unwrap()
            });
        let role = RoleController::get_role_controller(role_entity.clone()).unwrap();
        role.inner::<RoleController>().set_active(true);
        if global_state.asset_mgr().game().is_pal3_family() {
            role.inner::<RoleController>().set_nav_layer(
                global_state
                    .persistent_state()
                    .nav_layer()
                    .min(scn.nav().layer_count().saturating_sub(1)),
            );
        }
        let position = global_state.persistent_state_mut().position();
        role_entity.transform().borrow_mut().set_position(&position);
        if global_state.asset_mgr().game().is_pal3_family() {
            scn.initialize_player_camera(position);
            // Resume the view captured at save time. Fixed-view maps rely on
            // this: their scene entry procedure skips the camera setup on the
            // "already visited" branch, so without it the loaded game would
            // show the scene-type preset camera instead of the saved framing.
            if let Some(snapshot) = global_state.persistent_state().camera_snapshot() {
                scn.restore_camera_snapshot(position, snapshot);
            }
        }
        global_state.play_default_bgm();
    }

    fn play_mechanism_sound(&mut self, sound: &str) {
        if let Ok(data) = self.sce_vm.state().asset_mgr().load_snd_data(sound) {
            let mut source = self.sce_vm.global_state().create_sound_source();
            source.set_data(data, radiance::audio::Codec::Wav);
            source.play(false);
            self.sce_vm
                .global_state_mut()
                .add_sound_source(Rc::new(RefCell::new(source)));
        }
    }

    fn test_save(&self) {
        // Developer quick-save on the 1-4 keys (not an original PAL3 feature).
        // Left enabled only when PAL3_TEST_SAVE_KEYS is set so a stray digit
        // key press during normal play never overwrites a save slot.
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ENABLED.get_or_init(|| std::env::var_os("PAL3_TEST_SAVE_KEYS").is_some()) {
            return;
        }
        let input = self.input_engine.borrow_mut();
        let save_slot = if input.get_key_state(Key::Num1).pressed() {
            1
        } else if input.get_key_state(Key::Num2).pressed() {
            2
        } else if input.get_key_state(Key::Num3).pressed() {
            3
        } else if input.get_key_state(Key::Num4).pressed() {
            4
        } else {
            -1
        };

        self.sce_vm.state().capture_save_camera_snapshot();
        self.sce_vm
            .global_state()
            .persistent_state()
            .save(save_slot);
    }

    fn move_role(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        delta_sec: f32,
        scene: ComRc<IScene>,
        mouse_route: &mut Option<FieldMouseRoute>,
    ) -> bool {
        let role = scene_manager
            .get_resolved_role(self.sce_vm.state(), -1)
            .unwrap();
        let role_controller = RoleController::get_role_controller(role.clone()).unwrap();
        let controller = role_controller.inner::<RoleController>();
        let position = role.transform().borrow().position();
        let scn = scene_manager.scn_scene().unwrap();
        let scn = scn.inner::<crate::openpal3::scene::ScnScene>();
        let game = self.sce_vm.state().asset_mgr().game();
        let camera_basis = if game.is_pal3_family() {
            if !scn.treasure_mouse_active() {
                scn.initialize_player_camera(position);
            }
            scn.camera_movement_basis()
        } else {
            None
        };
        let basis = camera_basis.unwrap_or_else(|| scene.camera().transform().matrix().clone());
        let input = self.field_movement_input();
        let keyboard = if game.is_pal3_family() {
            pal3_keyboard_motion(input, &basis, controller.state() == RoleState::Running)
        } else {
            None
        };
        let (mut moving_direction, mut walking) =
            keyboard.unwrap_or_else(|| (input.world_direction(&basis), false));
        let mut speed = keyboard.map(|(_, walking)| if walking { 100. } else { 200. });
        let nav_layer = controller.nav_layer();
        let role_id = self.sce_vm.global_state().role_controlled();
        if moving_direction.norm() > 0.5
            || mouse_route
                .as_ref()
                .is_some_and(|route| route.layer != nav_layer || route.role != role_id)
        {
            *mouse_route = None;
        }
        if let Some(route) = mouse_route {
            if let Some(goal) = route.next_waypoint(position) {
                if delta_sec > 0. {
                    let offset = Vec3::new(goal.x - position.x, 0., goal.z - position.z);
                    let distance = offset.norm();
                    walking = route.gait == FieldGait::Walk;
                    moving_direction = Vec3::scalar_mul(distance.recip(), &offset);
                    speed = Some((distance / delta_sec).min(route.gait.speed()));
                }
            } else {
                *mouse_route = None;
            }
        }
        let target_position = scn.player_movement_target(
            nav_layer,
            position,
            moving_direction,
            delta_sec,
            speed,
            false,
            Some(controller),
        );

        let has_movement_input = moving_direction.norm() > 0.5;
        let can_wait = game.is_pal3_family()
            && !has_movement_input
            && controller.is_active()
            && !scn.treasure_mouse_active()
            && !self.sce_vm.is_busy();
        if !can_wait {
            self.standing_idle.clear_elapsed();
        }
        if has_movement_input && let Some(target_position) = target_position {
            if walking {
                controller.walk();
            } else {
                controller.run();
            }
            let look_at = Vec3::add(&position, &moving_direction);
            role.transform()
                .borrow_mut()
                .look_at(&look_at)
                .set_position(&target_position);
            controller.sync_external_position(target_position);

            self.sce_vm
                .global_state_mut()
                .persistent_state_mut()
                .set_position(target_position);
        } else {
            if has_movement_input && let Some(mut route) = mouse_route.take() {
                let previous = route.next_waypoint(position);
                if let Some(waypoints) = scn.field_mouse_route(controller, route.target) {
                    route.waypoints = waypoints;
                    if let (Some(old), Some(new)) = (previous, route.next_waypoint(position))
                        && (old.x - new.x).hypot(old.z - new.z) > 0.5
                    {
                        *mouse_route = Some(route);
                    }
                }
            }
            let standing = can_wait
                && self.standing_idle.playback == Some((role_id, controller.playback_id()))
                && controller.state() == RoleState::PlayingAnimation;
            if !standing {
                controller.idle();
            }
            if can_wait
                && self.standing_idle.advance(delta_sec, rand::random::<u32>)
                && !standing
                && controller.try_play_anim("c08", RoleAnimationRepeatMode::Repeat(1))
            {
                self.standing_idle.playback = Some((role_id, controller.playback_id()));
            }
        }
        has_movement_input
    }

    #[cfg(not(vita))]
    fn submit_scene_emitters(&self) {
        if let Some(scene) = self.scene_manager.scn_scene()
            && let Some(engine) = self.sce_vm.global_state().rendering_engine()
        {
            scene
                .inner::<crate::openpal3::scene::ScnScene>()
                .submit_scene_emitters(
                    &mut *engine.borrow_mut(),
                    self.sce_vm.global_state().role_controlled(),
                );
        }
    }

    fn sample_field_poison(
        &mut self,
        scene: &crate::openpal3::scene::ScnScene,
        entity: &ComRc<IEntity>,
    ) {
        let Some(controller) = RoleController::get_role_controller(entity.clone()) else {
            return;
        };
        let layer = controller.inner::<RoleController>().nav_layer();
        let position = entity.transform().borrow().position();
        let Some(terrain) = scene.field_terrain_at_position(layer, &position) else {
            return;
        };
        let mode = self
            .sce_vm
            .global_state_mut()
            .persistent_state_mut()
            .arm_field_poison(terrain, position);
        if let Some(mode) = mode
            && let Some(notice) = self.sce_vm.state().asset_mgr().field_poison_notice(mode)
        {
            self.sce_vm.state_mut().show_reward_notices(vec![notice]);
        }
    }

    fn finish_npc_interaction(&mut self) {
        if let Some(owner) = self.npc_interaction.take() {
            let same_scene = self
                .scene_manager
                .scn_scene()
                .is_some_and(|scene| scene.ptr_value() == owner.scene.ptr_value());
            owner.interaction.finish(same_scene);
        }
    }

    fn record_npc_interaction_title(&mut self) {
        let state = self.sce_vm.global_state_mut();
        if state.asset_mgr().game() == crate::GameType::PAL3A {
            let data = state.asset_mgr().stats_data();
            state
                .persistent_state_mut()
                .record_npc_interaction_title(&data);
        }
    }

    fn check_npc_interaction_owner(&mut self) {
        let Some(owner) = &self.npc_interaction else {
            return;
        };
        let same_scene = self
            .scene_manager
            .scn_scene()
            .is_some_and(|scene| scene.ptr_value() == owner.scene.ptr_value());
        let same_leader = self
            .scene_manager
            .get_resolved_role(self.sce_vm.state(), -1)
            .is_some_and(|leader| leader.ptr_value() == owner.interaction.leader.ptr_value());
        if !same_scene
            || !same_leader
            || owner
                .script
                .is_some_and(|script| !self.sce_vm.is_instance_alive(script))
        {
            self.finish_npc_interaction();
        }
    }

    fn update_npc_interaction(&mut self, delta_sec: f32, blocked: bool) -> bool {
        let Some(owner) = &self.npc_interaction else {
            return false;
        };
        if owner.script.is_some() {
            return true;
        }
        let input = self.field_movement_input();
        let manual_movement = input.arrows.iter().any(Option::is_some)
            || input.dpad.contains(&true)
            || input.stick != [0.; 2];
        if blocked || self.sce_vm.is_busy() || manual_movement {
            self.finish_npc_interaction();
            return false;
        }
        let owner = self.npc_interaction.as_mut().unwrap();
        let scn = owner.scene.inner::<ScnScene>();
        match scn.step_npc_approach(&mut owner.interaction, delta_sec) {
            NpcApproach::Moving => {
                let position = owner.interaction.leader.transform().borrow().position();
                scn.update_player_camera(position, delta_sec, 0.);
                self.sce_vm
                    .global_state_mut()
                    .persistent_state_mut()
                    .set_position(position);
            }
            NpcApproach::Ready => {
                let Some(proc) = owner.interaction.procedure else {
                    log::debug!(
                        "PAL3A kind-5 NPC reached; retail screen mode 16 is not implemented"
                    );
                    self.finish_npc_interaction();
                    return true;
                };
                owner.script = self.sce_vm.start_interaction_proc(proc);
                if owner.script.is_none() {
                    log::debug!("NPC procedure {proc} is not loaded");
                    self.finish_npc_interaction();
                }
            }
            NpcApproach::Blocked => self.finish_npc_interaction(),
        }
        true
    }

    fn field_pointer_position(
        &self,
        scene: &ScnScene,
        game: crate::GameType,
    ) -> Option<([f32; 2], [f32; 2])> {
        let io = self.ui.ui().io();
        let size = io.display_size;
        let mouse = io.mouse_pos;
        let style = if game == crate::GameType::PAL3 {
            MinimapStyle::Pal3
        } else {
            MinimapStyle::Pal3a
        };
        (!io.want_capture_mouse
            && (0..2).all(|axis| {
                size[axis].is_finite() && mouse[axis] >= 0. && mouse[axis] < size[axis]
            })
            && (scene.scene_type() == 1
                || scene.nav().layer_count() == 0
                || !compass_owns_pointer(style, size, mouse)))
        .then_some((size, mouse))
    }

    fn dispatch_field_interaction(
        &mut self,
        scene: &ComRc<crate::openpal3::comdef::IScnSceneComponent>,
        player: ComRc<IEntity>,
        interaction: WorldInteraction,
    ) {
        match interaction {
            WorldInteraction::CoinThrow(midpoint) if !self.sce_vm.is_busy() => {
                self.begin_coin_throw(scene.inner::<ScnScene>(), player, midpoint);
            }
            WorldInteraction::Procedure(proc_id) => {
                debug!("New proc triggered: {}", proc_id);
                self.sce_vm.call_proc(proc_id);
            }
            WorldInteraction::NpcProcedure(proc_id) => {
                if !self.sce_vm.is_busy() {
                    self.record_npc_interaction_title();
                }
                self.sce_vm.call_proc(proc_id);
            }
            WorldInteraction::Npc(target, proc) if !self.sce_vm.is_busy() => {
                // Retail 0x414116 credits the target before computing the approach.
                self.record_npc_interaction_title();
                if let Some(interaction) = scene
                    .inner::<ScnScene>()
                    .begin_npc_interaction(player, target, proc)
                {
                    self.npc_interaction = Some(FieldNpcInteraction {
                        scene: scene.clone(),
                        interaction,
                        script: None,
                    });
                }
            }
            _ => {}
        }
    }

    fn begin_coin_throw(&mut self, scene: &ScnScene, player: ComRc<IEntity>, midpoint: Vec3) {
        if self.coin_throw.is_some() {
            return;
        }
        let Some(owner_scene) = self.scene_manager.scene() else {
            return;
        };
        let Some(labels) = self.coin_throw_labels(coin_throw::STAKE_LABELS) else {
            return;
        };
        let Some(role) = RoleController::get_role_controller(player.clone()) else {
            log::warn!("Cannot start PAL3 coin throw without a controlled role");
            return;
        };
        let role = role.inner::<RoleController>();
        if !role.try_play_anim("c10", RoleAnimationRepeatMode::Repeat(1)) {
            log::warn!(
                "Cannot play PAL3 coin throw action c10 for {}",
                player.name()
            );
            return;
        }
        role.face_interaction_point(midpoint);
        scene.clear_ground_control();
        self.coin_throw = Some(FieldCoinThrow {
            scene: owner_scene,
            player,
            phase: CoinThrowPhase::Throwing(labels),
        });
    }

    fn coin_throw_labels<const N: usize>(&self, keys: [&str; N]) -> Option<[String; N]> {
        let assets = self.sce_vm.state().asset_mgr();
        let mut lines = [const { String::new() }; N];
        for (line, key) in lines.iter_mut().zip(keys) {
            let Some(text) = assets.field_notice(key) else {
                log::warn!("Missing PAL3 coin throw text {key}");
                return None;
            };
            *line = text;
        }
        Some(lines)
    }

    fn show_coin_throw_notice(&mut self, key: &str) {
        if let Some([text]) = self.coin_throw_labels([key]) {
            self.sce_vm.state_mut().show_mechanism_notice(text);
        }
    }

    fn prepare_coin_reward(
        &self,
        player: &ComRc<IEntity>,
    ) -> Option<(ComRc<IEntity>, [String; 2])> {
        let labels = self.coin_throw_labels(coin_throw::REWARD_LABELS)?;
        let Some(actor) =
            self.sce_vm
                .state()
                .asset_mgr()
                .load_role("368", "z1", "PAL3_COIN_REWARD".into(), true)
        else {
            log::warn!("Cannot load PAL3 coin throw reward actor 368");
            return None;
        };
        let Some(role) = RoleController::get_role_controller(actor.clone()) else {
            log::warn!("PAL3 coin throw reward actor has no role controller");
            return None;
        };
        let role = role.inner::<RoleController>();
        let position = Vec3::new(-5.19, -29.88, 27.82);
        actor.transform().borrow_mut().set_position(&position);
        role.face_interaction_point(player.transform().borrow().position());
        role.set_active(true);
        if !role.set_model_tint(Some([1., 81. / 255., 16. / 255.])) {
            log::warn!("Cannot tint PAL3 coin throw reward actor 368");
            return None;
        }
        Some((actor, labels))
    }

    fn update_coin_throw(&mut self, delta_sec: f32) -> bool {
        let Some(FieldCoinThrow {
            scene,
            player,
            phase,
        }) = self.coin_throw.take()
        else {
            return false;
        };
        if self
            .scene_manager
            .scene()
            .is_none_or(|current| current.ptr_value() != scene.ptr_value())
        {
            return false;
        }
        self.sce_vm.global_state_mut().update(delta_sec);
        let next = match phase {
            CoinThrowPhase::Throwing(labels) => {
                let Some(role) = RoleController::get_role_controller(player.clone()) else {
                    log::warn!("Lost PAL3 coin throw controlled role");
                    return true;
                };
                if role.inner::<RoleController>().state() == RoleState::PlayingAnimation {
                    CoinThrowPhase::Throwing(labels)
                } else {
                    self.sce_vm.state().begin_dialog_selection(&labels);
                    CoinThrowPhase::Stake
                }
            }
            CoinThrowPhase::Stake => {
                let row = self.sce_vm.state().render_dialog_selection();
                if row == -1 {
                    CoinThrowPhase::Stake
                } else {
                    let Some(stake) = Stake::from_row(row) else {
                        return true;
                    };
                    let (wallet, total) = {
                        let state = self.sce_vm.global_state().persistent_state();
                        (state.money(), state.coin_throw_total())
                    };
                    if wallet < stake.gold() {
                        self.show_coin_throw_notice("NotMoney");
                        return true;
                    }
                    let Some(total) = total.checked_add(stake.gold()) else {
                        log::warn!("PAL3 coin throw total exceeds the supported range");
                        return true;
                    };
                    let milestone = if total >= coin_throw::REWARD_TOTAL {
                        let Some(reward) = self.prepare_coin_reward(&player) else {
                            return true;
                        };
                        Some(reward)
                    } else {
                        None
                    };
                    let state = self.sce_vm.global_state_mut();
                    if state.persistent_state_mut().pay_coin_throw(stake).is_none() {
                        log::warn!("PAL3 coin throw payment was not accepted");
                        return true;
                    }
                    if let Err(error) = state.play_sound_with_count("wb021", 1) {
                        log::warn!("Cannot play PAL3 coin throw sound wb021: {error}");
                    }
                    CoinThrowPhase::Paid(stake, milestone)
                }
            }
            CoinThrowPhase::Paid(_, Some((actor, labels))) => {
                scene.add_entity(actor.clone());
                self.sce_vm.state().begin_dialog_selection(&labels);
                CoinThrowPhase::Reward(CoinRewardActor(scene.clone(), actor))
            }
            CoinThrowPhase::Paid(stake, None) => {
                if let Some(item) =
                    stake.roll_item(|| self.sce_vm.global_state_mut().next_chest_rng())
                {
                    let data = self.sce_vm.state().asset_mgr().stats_data();
                    let (notices, sounds) = apply_pickup_rewards(
                        &mut self.sce_vm.global_state_mut().persistent_state_mut(),
                        &data,
                        vec![(item, 0)],
                    );
                    self.sce_vm.state_mut().show_reward_notices(notices);
                    for _ in 0..sounds {
                        self.play_mechanism_sound("wa006");
                    }
                } else {
                    self.show_coin_throw_notice("Nothing");
                }
                return true;
            }
            CoinThrowPhase::Reward(actor) => {
                let row = self.sce_vm.state().render_dialog_selection();
                if self
                    .input_engine
                    .borrow()
                    .get_key_state(Key::Escape)
                    .pressed()
                {
                    return true;
                }
                if row != -1 {
                    if let Some(bonus) = coin_throw::reward_bonus(row) {
                        let data = self.sce_vm.state().asset_mgr().stats_data();
                        if !self
                            .sce_vm
                            .global_state_mut()
                            .persistent_state_mut()
                            .stats_mut()
                            .add_base_attributes(0, bonus, &data)
                        {
                            log::warn!("Cannot apply PAL3 coin throw reward to role 0");
                        }
                    }
                    return true;
                }
                CoinThrowPhase::Reward(actor)
            }
        };
        self.coin_throw = Some(FieldCoinThrow {
            scene,
            player,
            phase: next,
        });
        true
    }

    fn refresh_field_waits(&mut self, scn: &ScnScene) {
        let scene_key = (scn.name().to_owned(), scn.sub_name().to_owned());
        if self.tracked_scene_key.as_ref() != Some(&scene_key) {
            // Scene transitions clear node waits, not registered script waits.
            self.encounter_waits.clear_nodes();
            self.tracked_scene_key = Some(scene_key);
        }
        for id in self.sce_vm.tracked_instance_ids() {
            if !self.encounter_waits.script_waits().contains(&id) {
                self.encounter_waits.add_script(id);
            }
        }
        for id in scn.blocking_node_ids() {
            if !self.encounter_waits.node_waits().contains(&id) {
                self.encounter_waits.add_node(id);
            }
        }
        self.encounter_waits.prune(
            |id| self.sce_vm.is_instance_alive(id),
            |id| scn.node_wait_state(id),
        );
    }

    fn do_update(
        &mut self,
        delta_sec: f32,
        footstep_cue: &mut Option<&'static str>,
    ) -> Option<ComRc<IDirector>> {
        let mut field_mouse = std::mem::take(&mut self.field_mouse);
        if self.update_coin_throw(delta_sec) {
            return None;
        }
        if self.row.is_some() && self.update_combat_trial(delta_sec) {
            return None;
        }
        if self.update_row(delta_sec) {
            self.update_field_script(delta_sec);
            return None;
        }
        if self.update_encampment(delta_sec) {
            return None;
        }
        if self.update_appraisal(delta_sec) {
            return None;
        }
        if self.update_skiing(delta_sec) {
            // Advance audio without resuming the suspended field script.
            self.sce_vm.global_state_mut().update(delta_sec);
            return None;
        }
        if self.update_combat_trial(delta_sec) {
            return None;
        }
        let was_loading = self.sce_vm.is_loading();
        // A Space edge used to close a script or menu must not also reach the field.
        let field_interact_was_available = !self.sce_vm.is_busy()
            && self.npc_interaction.is_none()
            && !self.sce_vm.state().status_renderer().is_menu_open();
        let previous_scene = self.scene_manager.scn_scene();
        self.update_field_script(delta_sec);
        if previous_scene.as_ref().map(|scene| scene.ptr_value())
            != self
                .scene_manager
                .scn_scene()
                .as_ref()
                .map(|scene| scene.ptr_value())
        {
            field_mouse = FieldMouseMovement::default();
        }
        self.check_npc_interaction_owner();
        if let Some((id, proc)) = self.sce_vm.state_mut().take_row() {
            match crate::openpal3::row::RowArena::enter(
                self.sce_vm.state().asset_mgr(),
                &self.scene_manager,
                id,
            ) {
                Ok(arena) => {
                    self.row = Some(arena);
                    self.sce_vm.state_mut().set_row_active(true, proc);
                    return None;
                }
                Err(error) => log::warn!("Cannot enter PAL3 Row: {error:#}"),
            }
        }
        if let Some(operand) = self.sce_vm.state_mut().take_encampment() {
            match crate::openpal3::encampment::Encampment::enter(
                self.sce_vm.state().asset_mgr(),
                &self.scene_manager,
                operand,
            ) {
                Ok(arena) => {
                    self.encampment = Some(arena);
                    self.sce_vm.state_mut().set_encampment_active(true);
                    return None;
                }
                Err(error) => {
                    log::warn!("Cannot enter PAL3 Encampment: {error:#}");
                    self.sce_vm.state_mut().set_encampment_active(false);
                }
            }
        }
        if self.sce_vm.state_mut().take_ghost_hunt_entry() {
            match GhostHuntArena::enter(self.sce_vm.state().asset_mgr(), &self.scene_manager) {
                Ok(mut arena) => {
                    arena.load_campaign_progress();
                    self.sce_vm
                        .state()
                        .status_renderer()
                        .inner::<Pal3StatusRenderer>()
                        .reset_ghost_minimap();
                    // PAL3A 0x515fb3 starts Music\P53.mp3 for the arena.
                    arena.owns_bgm = self.sce_vm.global_state_mut().play_temporary_bgm("P53");
                    self.ghost_hunt = Some(arena);
                    return None;
                }
                Err(error) => log::warn!("Cannot enter PAL3A Ghost Hunt: {error:#}"),
            }
        }
        if self.sce_vm.state_mut().take_hide_and_seek_entry() {
            self.start_hide_and_seek(false);
        }
        if self.sce_vm.state_mut().take_appraisal_entry() {
            self.start_appraisal(false);
        }
        if let Some(after_proc_id) = self.sce_vm.state_mut().take_pending_skiing_entry() {
            let proc = if after_proc_id > 0 {
                Some(after_proc_id as u32)
            } else {
                None
            };
            self.start_skiing(false, proc);
        }
        if self.update_combat_trial(0.) {
            return None;
        }

        // Freeze the whole game world while the full-screen status (状态)
        // menu is open, but only when the player actually has control —
        // never mid-cutscene, where the SCE VM is driving animations.
        // `IScene::set_active(false)` makes the scene's per-frame entity
        // update a no-op, so NPC patrols, role animations and world
        // transforms all hold their pose; we also skip the world sim
        // below so movement/triggers stop too.
        let adv_enabled = self.sce_vm.global_state().adv_input_enabled();
        let renderer = self.sce_vm.state().status_renderer();
        // In exploration, Escape opens the system menu (equivalent to tapping
        // the HUD portrait). Disabled while a cutscene/dialogue is running or
        // the SCE VM is busy.
        //
        // The menu itself closes on the same Escape edge, and UI render runs
        // before `do_update`: on the frame the menu is closed the Escape edge
        // is still set, so only opening when the menu was also closed on the
        // previous frame avoids immediately reopening it.
        let menu_open = renderer.is_menu_open();
        let menu_was_open = std::mem::replace(&mut self.status_menu_open_last, menu_open);
        if adv_enabled
            && !menu_open
            && !menu_was_open
            && !self.sce_vm.is_busy()
            && !renderer.is_game_over()
            && self
                .input_engine
                .borrow()
                .get_key_state(Key::Escape)
                .pressed()
        {
            renderer.set_menu_open(true);
            self.status_menu_open_last = true;
        }
        if renderer.is_menu_open() && self.sce_vm.state().asset_mgr().game().is_pal3_family() {
            renderer
                .inner::<Pal3StatusRenderer>()
                .field_cursor
                .draw_menu(
                    self.ui.ui(),
                    self.ui.dpi_scale(),
                    #[cfg(windows)]
                    Some(self.sce_vm.state().asset_mgr().vfs()),
                    |id| {
                        self.ui
                            .texture_resolver()
                            .and_then(|cache| cache.borrow_mut().resolve(id))
                    },
                );
        }
        let freeze = renderer.is_game_over()
            || (adv_enabled && renderer.is_menu_open())
            || self.sce_vm.state().completion_pending()
            || was_loading
            || self.sce_vm.is_loading();
        if freeze
            && self
                .npc_interaction
                .as_ref()
                .is_some_and(|owner| owner.script.is_none())
        {
            self.finish_npc_interaction();
        }
        if let Some(scene) = self.scene_manager.scene() {
            scene.set_active(!freeze);
        }

        if freeze {
            return None;
        }

        self.update_hide_and_seek(delta_sec);

        if let Some(scene) = self.scene_manager.scn_scene() {
            let scene = scene.inner::<crate::openpal3::scene::ScnScene>();
            scene.update_hy_follow(delta_sec);
            scene.update_paper_spirit();
            scene.update_sky_effects(delta_sec);
            #[cfg(not(vita))]
            scene.update_scene_emitters(delta_sec, self.sce_vm.global_state_mut());
            let player = self
                .scene_manager
                .get_resolved_role(self.sce_vm.state(), -1)
                .and_then(|entity| {
                    let controller = RoleController::get_role_controller(entity.clone())?;
                    Some((entity, controller.inner::<RoleController>().nav_layer()))
                });
            scene.set_mechanism_player(player.clone());
            scene.set_mechanism_script_running(self.sce_vm.state().context().is_running());
            scene.set_mechanism_party_count(
                self.sce_vm
                    .global_state()
                    .persistent_state()
                    .party()
                    .members()
                    .count(),
            );
            let procs = if self.sce_vm.state().asset_mgr().game() == crate::GameType::PAL3A {
                scene.update_mechanisms_with_rng(delta_sec, &mut || {
                    self.sce_vm.global_state_mut().next_chest_rng()
                })
            } else {
                scene.update_mechanisms(delta_sec)
            };
            scene.update_treasure_mouse(delta_sec);
            let game = self.sce_vm.state().asset_mgr().game();
            let hazard = game
                .is_pal3_family()
                .then(|| scene.update_hazard_damage(delta_sec, &mut self.hazard_cooldown))
                .flatten();
            let rewards = scene.take_pickup_rewards();
            let chest_rewards = scene.take_chest_rewards();
            let notices = scene.take_mechanism_notices();
            let mut reward_notices = vec![];
            let mut reward_sound_count = 0;
            let poisoned = game.is_pal3_family()
                && self
                    .sce_vm
                    .global_state()
                    .persistent_state()
                    .has_field_poison();
            let stats_data = (!rewards.is_empty()
                || hazard.is_some()
                || poisoned
                || (game == crate::GameType::PAL3A && !chest_rewards.is_empty()))
            .then(|| self.sce_vm.state().asset_mgr().stats_data());
            let mut damage_delta = 0;
            let mut field_damage = None;
            {
                let state = self.sce_vm.global_state_mut();
                let mut persistent = state.persistent_state_mut();
                if poisoned && let Some((entity, _)) = &player {
                    field_damage = persistent.tick_field_poison(
                        entity.transform().borrow().position(),
                        delta_sec,
                        stats_data.as_ref().unwrap(),
                    );
                }
                if let Some(fraction) = hazard {
                    let party = persistent.party().clone();
                    let role = persistent.role_controlled();
                    let deltas = persistent.stats_mut().hazard_damage(
                        &party,
                        fraction,
                        stats_data.as_ref().unwrap(),
                    );
                    damage_delta = deltas.get(role as usize).copied().unwrap_or(0);
                }
                if let Some(data) = &stats_data {
                    (reward_notices, reward_sound_count) =
                        apply_pickup_rewards(&mut persistent, data, rewards);
                }
                for reward in chest_rewards {
                    if let Some(percent) = reward.pal3a_exp_percent {
                        let data = stats_data.as_ref().unwrap();
                        let experience =
                            persistent.apply_pal3a_chest_experience(reward.role, percent, data);
                        if experience > 0 {
                            reward_notices.push(format!("经验增加{experience}"));
                        }
                    } else if reward.experience != 0 && game == crate::GameType::PAL3 {
                        persistent
                            .stats_mut()
                            .add_experience(reward.role, reward.experience);
                        reward_notices.push(format!("经验增加{}", reward.experience));
                    }
                    persistent.add_favor(reward.role, reward.favor);
                    log::info!("PAL3 chest reward: {reward:?}");
                }
                scene.snapshot_mechanisms(&mut persistent);
                if let Some((entity, _)) = player.as_ref().filter(|_| game.is_pal3_family()) {
                    persistent.set_position(entity.transform().borrow().position());
                    if let Some(controller) = RoleController::get_role_controller(entity.clone()) {
                        persistent.set_nav_layer(controller.inner::<RoleController>().nav_layer());
                    }
                }
            }
            if !notices.is_empty() {
                self.sce_vm
                    .state_mut()
                    .show_mechanism_notice(notices.join("\n"));
            }
            self.sce_vm.state_mut().show_reward_notices(reward_notices);
            for (delta, voice) in field_damage.into_iter().chain([(damage_delta, true)]) {
                if delta >= 0 {
                    continue;
                }
                self.sce_vm.state_mut().show_hazard_damage(delta);
                let role = self.sce_vm.global_state().role_controlled();
                let sounds = if game == crate::GameType::PAL3A {
                    ["we002", "we003", "we004", "we005", "we006"]
                } else {
                    ["we015", "we016", "we017", "we018", "we019"]
                };
                if voice && let Some(sound) = sounds.get(role as usize) {
                    self.play_mechanism_sound(sound);
                }
            }
            for sound in scene.take_mechanism_sounds() {
                self.play_mechanism_sound(&sound);
            }
            for _ in 0..reward_sound_count {
                self.play_mechanism_sound("wa006");
            }
            for proc_id in procs {
                self.sce_vm.call_proc(proc_id);
            }
            if adv_enabled
                && game.is_pal3_family()
                && delta_sec > 0.
                && self.npc_interaction.is_none()
                && !self.sce_vm.state().context().is_running()
                && let Some((entity, _)) = &player
            {
                let ui = self.ui.ui();
                let input = self.input_engine.borrow();
                if let Some((size, mouse)) = self.field_pointer_position(scene, game)
                    && field_interact_was_available
                    && adventure_jump_input(
                        ui.is_mouse_clicked(imgui::MouseButton::Right),
                        input
                            .get_mouse_button_state(radiance::input::MouseButton::Right)
                            .pressed(),
                        ui.io().want_capture_mouse,
                    )
                {
                    scene.begin_mouse_jump(entity.clone(), size, mouse);
                } else if !ui.io().want_capture_keyboard
                    && input.get_key_state(FIELD_JUMP_KEY).pressed()
                {
                    scene.begin_keyboard_jump(entity.clone());
                }
            }
            let mechanism_locked = scene.mechanism_input_locked();
            // Ambient roles keep ticking when only player input is locked.
            scene.step_ambient_patrols(delta_sec);
            let interaction_locked = self.update_npc_interaction(delta_sec, mechanism_locked);
            if (interaction_locked || !adv_enabled || mechanism_locked)
                && let Some((entity, _)) = &player
                && let Some(controller) = RoleController::get_role_controller(entity.clone())
            {
                // PAL3 samples the controlled role's current gait even without field input.
                let controller = controller.inner::<RoleController>();
                let position = entity.transform().borrow().position();
                *footstep_cue = field_footstep_cue(
                    game,
                    self.sce_vm.global_state().role_controlled(),
                    controller.state(),
                    scene.field_terrain_at_position(controller.nav_layer(), &position),
                    true,
                );
            }
            if interaction_locked {
                self.standing_idle.clear_elapsed();
                if let Some((entity, _)) = &player
                    && self.sce_vm.has_active_script()
                {
                    scene.update_locked_camera(entity.transform().borrow().position(), delta_sec);
                }
                return None;
            }
            if !adv_enabled || mechanism_locked {
                self.standing_idle.clear_elapsed();
                scene.clear_ground_control();
                if let Some((entity, _)) = player {
                    let position = entity.transform().borrow().position();
                    if game.is_pal3_family() {
                        self.sample_field_poison(scene, &entity);
                        scene.update_locked_camera(position, delta_sec);
                    } else if adv_enabled
                        && scene.traversal_in_progress()
                        && !scene.treasure_mouse_active()
                    {
                        self.update_legacy_camera(position);
                    }
                }
                return None;
            }
        }
        if !adv_enabled {
            return None;
        }

        if self.scene_manager.scene().is_none() {
            return None;
        }

        self.test_save();

        let game = self.sce_vm.state().asset_mgr().game();
        let mut field_owned = false;
        if game.is_pal3_family()
            && field_interact_was_available
            && !self.sce_vm.is_busy()
            && let Some(scene_rc) = self.scene_manager.scn_scene()
            && let Some(player) = self
                .scene_manager
                .get_resolved_role(self.sce_vm.state(), -1)
            && let Some(owner) = RoleController::get_role_controller(player.clone())
        {
            let scene = scene_rc.inner::<ScnScene>();
            let controller = owner.inner::<RoleController>();
            let ui = self.ui.ui();
            let clicked = ui.is_mouse_clicked(imgui::MouseButton::Left);
            let down = ui.is_mouse_down(imgui::MouseButton::Left);
            field_mouse
                .clicks
                .poll(down, clicked, (ui.time() * 1000.) as u64 as u32);
            let retarget = field_mouse.clicks.retarget(delta_sec);
            let status = self.sce_vm.state().status_renderer();
            let status = status.inner::<Pal3StatusRenderer>();
            let io = ui.io();
            let hud_owned = status.hud_owns_left_pointer(
                game == crate::GameType::PAL3A,
                io.display_size,
                io.mouse_pos,
                clicked,
            );
            let pointer = self.field_pointer_position(scene, game);
            field_owned = controller.is_active() && !scene.treasure_mouse_active();
            if hud_owned || (clicked && pointer.is_none()) {
                field_mouse = FieldMouseMovement::default();
            }
            if let Some(pointer) = pointer
                && !hud_owned
                && let Some(hit) = scene.field_pointer_with_steering(controller, pointer, retarget)
            {
                status.field_cursor.draw(
                    ui,
                    pointer.1,
                    hit.cursor,
                    self.ui.dpi_scale(),
                    #[cfg(windows)]
                    Some(self.sce_vm.state().asset_mgr().vfs()),
                    |id| {
                        self.ui
                            .texture_resolver()
                            .and_then(|cache| cache.borrow_mut().resolve(id))
                    },
                );
                let goal = match hit.target {
                    FieldPointerTarget::Npc(action) if clicked => {
                        self.dispatch_field_interaction(&scene_rc, player, action);
                        return None;
                    }
                    FieldPointerTarget::Object(id) if clicked => {
                        let position = player.transform().borrow().position();
                        if let Some(action) =
                            scene.interact_field_object(controller.nav_layer(), &position, Some(id))
                        {
                            self.dispatch_field_interaction(&scene_rc, player, action);
                        }
                        return None;
                    }
                    FieldPointerTarget::Ground(point) => point,
                    _ => hit.hover_steering,
                };
                if clicked && down {
                    field_mouse.clicks.steering = matches!(
                        hit.target,
                        FieldPointerTarget::Ground(_) | FieldPointerTarget::Jump
                    );
                }
                if (clicked && down || retarget)
                    && let Some(gait) = field_mouse.clicks.gait
                {
                    field_mouse.retarget(
                        goal,
                        gait,
                        controller.nav_layer(),
                        self.sce_vm.global_state().role_controlled(),
                        |goal| scene.field_mouse_route(controller, goal),
                    );
                }
            }
        }
        if !field_owned {
            field_mouse = FieldMouseMovement::default();
        }
        let has_movement_input = self.move_role(
            self.scene_manager.clone(),
            delta_sec,
            self.scene_manager.scene().unwrap(),
            &mut field_mouse.route,
        );
        self.field_mouse = field_mouse;
        if self.sce_vm.state().asset_mgr().game().is_pal3_family()
            && let Some(scene) = self.scene_manager.scn_scene()
            && let Some(entity) = self
                .scene_manager
                .get_resolved_role(self.sce_vm.state(), -1)
        {
            self.sample_field_poison(scene.inner::<crate::openpal3::scene::ScnScene>(), &entity);
        }

        if self.sce_vm.state().asset_mgr().game().is_pal3_family() {
            self.sce_vm
                .global_state_mut()
                .persistent_state_mut()
                .advance_encounter_helpers(delta_sec);
        }

        let helpers = self
            .sce_vm
            .global_state()
            .persistent_state()
            .encounter_helpers();
        let monsters_active = self.sce_vm.global_state().story_battle().trial_enabled()
            && !self.sce_vm.global_state().story_battle().suspended()
            && self.sce_vm.state().asset_mgr().game().is_pal3_family();
        let role_input_counter = self.sce_vm.global_state().role_input_counter();
        if monsters_active
            && let Some(player) = self
                .scene_manager
                .get_resolved_role(self.sce_vm.state(), -1)
            && let Some(scene_rc) = self.scene_manager.scn_scene()
        {
            scene_rc
                .inner::<crate::openpal3::scene::ScnScene>()
                .step_monsters_with_helpers(delta_sec, &player, role_input_counter, helpers);
        }

        // Advance patrolling monsters after monster AI state
        // transitions (so locked-input Patrol -> Paused prevents a 1-frame patrol step).
        if role_input_counter > 0 {
            let scene_rc = self.scene_manager.scn_scene().unwrap();
            scene_rc
                .inner::<crate::openpal3::scene::ScnScene>()
                .step_monster_patrols(delta_sec);
        }

        if helpers.sight
            && self.sce_vm.state().asset_mgr().game() == crate::GameType::PAL3
            && let Some(scene) = self.scene_manager.scene()
            && let Some(scene_rc) = self.scene_manager.scn_scene()
        {
            let scn = scene_rc.inner::<crate::openpal3::scene::ScnScene>();
            let markers = scn.active_monster_sight_markers();
            if !markers.is_empty() {
                let ui = self.ui.ui();
                let [display_w, display_h] = ui.io().display_size;
                if display_w.is_finite()
                    && display_h.is_finite()
                    && display_w > 0.0
                    && display_h > 0.0
                {
                    let camera = scene.camera();
                    let world = camera.transform().matrix();
                    let cam_pos = camera.transform().position();
                    let proj = camera.projection_matrix();
                    let draw_list = ui.get_background_draw_list();
                    let color = [200.0 / 255.0, 200.0 / 255.0, 200.0 / 255.0, 128.0 / 255.0];
                    for (anchor, count) in markers {
                        let v = radiance::math::Vec3::new(anchor[0], anchor[1], anchor[2]);
                        let delta = radiance::math::Vec3::sub(&v, &cam_pos);
                        let local: [f32; 3] = std::array::from_fn(|axis| {
                            (f64::from(delta.x) * f64::from(world[0][axis])
                                + f64::from(delta.y) * f64::from(world[1][axis])
                                + f64::from(delta.z) * f64::from(world[2][axis]))
                                as f32
                        });
                        if local.iter().any(|x| !x.is_finite()) || local[2] >= -f32::EPSILON {
                            continue;
                        }
                        // Native PAL3 `0x40c916`: subtract 0.05 (`[0x56a778]`) from NDC X.
                        let ndc_x = (-f64::from(local[0]) / f64::from(local[2])
                            * f64::from(proj[0][0])) as f32
                            - 0.05;
                        let ndc_y = (-f64::from(local[1]) / f64::from(local[2])
                            * f64::from(proj[1][1])) as f32;
                        if ndc_x.is_finite() && ndc_y.is_finite() {
                            let screen = [
                                (ndc_x + 1.0) * 0.5 * display_w,
                                (1.0 - ndc_y) * 0.5 * display_h,
                            ];
                            draw_list.add_text(screen, color, format!("{count}"));
                        }
                    }
                }
            }
        }

        if monsters_active && !self.sce_vm.global_state().debug_skip_combat() {
            let trigger = self
                .scene_manager
                .get_resolved_role(self.sce_vm.state(), -1)
                .and_then(|player| {
                    let scene_rc = self.scene_manager.scn_scene()?;
                    let scn = scene_rc.inner::<crate::openpal3::scene::ScnScene>();
                    self.refresh_field_waits(scn);
                    scn.poll_world_encounter_with_blockers(
                        &player,
                        role_input_counter,
                        self.encounter_waits.blocking_counts(),
                    )
                });
            if let Some(trigger) = trigger {
                let source_ordinal = trigger.source_ordinal;
                match self
                    .sce_vm
                    .global_state_mut()
                    .request_world_encounter(trigger)
                {
                    Ok(_) => {
                        if self.update_combat_trial(0.) {
                            return None;
                        }
                    }
                    Err(error) => {
                        log::warn!(
                            "Skipped world encounter for source role {}: {error:?}",
                            source_ordinal
                        );
                    }
                }
            }
        }

        let game = self.sce_vm.state().asset_mgr().game();
        let native_camera = game.is_pal3_family();
        if !native_camera {
            self.camera_rotation =
                get_camera_rotation(self.input_engine.clone(), self.camera_rotation, delta_sec);
        }

        let player = self
            .scene_manager
            .get_resolved_role(self.sce_vm.state(), -1)
            .unwrap();
        let controller = RoleController::get_role_controller(player.clone()).unwrap();
        let controller = controller.inner::<RoleController>();
        let scene_rc = self.scene_manager.scn_scene().unwrap();
        let scn = scene_rc.inner::<crate::openpal3::scene::ScnScene>();
        if let Some((new_layer, new_position)) =
            scn.update_player_layer(&player, controller, has_movement_input)
        {
            let state = self.sce_vm.global_state_mut();
            let mut persistent = state.persistent_state_mut();
            persistent.set_position(new_position);
            persistent.set_nav_layer(new_layer);
        }
        let position = player.transform().borrow().position();
        let nav_layer = controller.nav_layer();
        *footstep_cue = field_footstep_cue(
            game,
            self.sce_vm.global_state().role_controlled(),
            controller.state(),
            scn.field_terrain_at_position(nav_layer, &position),
            false,
        );
        if !scn.treasure_mouse_active() {
            if !native_camera {
                self.update_legacy_camera(position);
            } else if game == crate::GameType::PAL3A && self.sce_vm.has_active_script() {
                scn.update_locked_camera(position, delta_sec);
            } else {
                let input = self.input_engine.borrow();
                let stick = input.get_axis_state(Axis::RightStickX).value();
                let stick = if stick.abs() < 0.1 { 0. } else { stick };
                // Continuous Q/E rotation replaces the original per-press camera
                // steps; WASD is reserved for movement (see MovementInput::sample).
                let keyboard = i8::from(input.get_key_state(Key::Q).is_down())
                    - i8::from(input.get_key_state(Key::E).is_down());
                if !self.ui.ui().io().want_capture_mouse {
                    scn.turn_player_camera_with_wheel(position, input.get_mouse_wheel());
                    // Right mouse button drag rotates the field camera on
                    // OHOS only; on desktop right click triggers the original
                    // mouse jump, so leave it untouched there.
                    #[cfg(ohos)]
                    if input
                        .get_mouse_button_state(radiance::input::MouseButton::Right)
                        .is_down()
                    {
                        let (dx, _) = input.get_mouse_delta();
                        if dx != 0. && dx.is_finite() {
                            scn.turn_player_camera_drag(position, dx);
                        }
                    }
                }
                scn.update_player_camera(position, delta_sec, stick + f32::from(keyboard));
            }
        }
        self.sce_vm
            .try_start_nav_proc(|| scn.poll_nav_trigger(nav_layer, &position));

        let interact_pressed = {
            let input = self.input_engine.borrow();
            (!game.is_pal3_family()
                || (field_interact_was_available
                    && !self.sce_vm.is_busy()
                    && !self.ui.ui().io().want_capture_keyboard))
                && field_interact_pressed(game, |key| input.get_key_state(key).pressed())
        };
        if interact_pressed {
            let trigger_proc_id = {
                let scene = scene_rc.inner::<crate::openpal3::scene::ScnScene>();
                scene.select_world_interaction(
                    nav_layer,
                    &position,
                    self.sce_vm.global_state().role_controlled(),
                )
            };
            if let Some(interaction) = trigger_proc_id {
                self.dispatch_field_interaction(&scene_rc, player, interaction);
                return None;
            }

            let result = {
                let scene = scene_rc.inner::<crate::openpal3::scene::ScnScene>();
                scene.test_ladder(nav_layer, &position)
            };
            match result {
                Some(LadderTestResult::NewPosition((new_layer, new_position))) => {
                    debug!(
                        "Ladder detected, new_layer: {:?} new position: {:?}",
                        &new_layer, &new_position
                    );

                    if new_layer {
                        let e = self
                            .scene_manager
                            .get_resolved_role(self.sce_vm.state(), -1)
                            .unwrap();
                        let r = RoleController::get_role_controller(e).unwrap();
                        r.inner::<RoleController>().switch_nav_layer();
                    }

                    self.scene_manager
                        .get_resolved_role(self.sce_vm.state(), -1)
                        .unwrap()
                        .transform()
                        .borrow_mut()
                        .set_position(&new_position);
                }
                Some(LadderTestResult::SceProc(proc_id)) => {
                    debug!("Ladder detected, proc_id {}", &proc_id);
                    self.sce_vm.call_proc(proc_id);
                }
                None => {}
            }
        }

        None
    }

    fn update_legacy_camera(&self, position: Vec3) {
        self.scene_manager
            .scene()
            .unwrap()
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(400., 400., 400.))
            .rotate_axis_angle(&Vec3::UP, self.camera_rotation)
            .translate(&position)
            .look_at(&position);
    }
}
