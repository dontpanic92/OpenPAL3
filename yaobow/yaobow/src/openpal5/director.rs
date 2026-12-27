//! PAL5 story-runtime director — drives the Lua VM that runs PAL5's game
//! scripts. Construction mirrors `OpenSWD5Director` (build context + VM,
//! resume per frame), but the command handlers + Lua bridge are PAL5's
//! own (in [`super::context`] / [`super::commands`]).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crosscom::ComRc;
use radiance::comdef::{IDirector, IDirectorImpl, ISceneExt, ISceneManager};
use radiance::input::{InputEngine, Key};
use radiance::math::Vec3;
use radiance::radiance::UiManager;
use radiance::utils::free_view::FreeViewController;
use shared::GameType;

#[cfg(feature = "agent")]
use radiance::scene::{CoreScene, SceneCaptureClock};
#[cfg(feature = "agent")]
use shared::agent_common::AgentBridge;
#[cfg(feature = "agent")]
use std::time::Duration;

use super::context::Pal5ScriptContext;
use super::world::{Pal5WorldRuntime, StoryStepOutcome};

pub struct Pal5StoryDirector {
    world: Pal5WorldRuntime,
    /// Agent-server bridge. `None` for a normal windowed launch;
    /// `Some(_)` when `--pal5 --agent-port` was passed, in which case
    /// `update` honours pause / fixed-step and fast-forward.
    #[cfg(feature = "agent")]
    agent_bridge: Option<Rc<AgentBridge>>,
    #[cfg(feature = "agent")]
    capture_elapsed: Cell<Duration>,

    /// Free-fly debug camera, toggled with the `` ` ``/tilde key. While
    /// active the director freezes the plot (the Lua VM and scripted
    /// visuals stop advancing) and drives the scene camera with the
    /// shared [`FreeViewController`], so the scene can be inspected
    /// without progressing the story. This is a director concern, not a
    /// script concern, so it lives here rather than in
    /// [`Pal5ScriptContext`].
    debug_cam: Cell<bool>,
    free_view: FreeViewController,
    input: Rc<RefCell<dyn InputEngine>>,
    scene_manager: ComRc<ISceneManager>,
    ui: Rc<UiManager>,
    return_to_title: Option<Box<dyn Fn(f32) -> ComRc<IDirector>>>,
    title_water_time: Cell<f32>,
}

ComObject_Pal5StoryDirector!(super::Pal5StoryDirector);

impl Pal5StoryDirector {
    pub fn new(
        context: Pal5ScriptContext,
        input: Rc<RefCell<dyn InputEngine>>,
        scene_manager: ComRc<ISceneManager>,
        ui: Rc<UiManager>,
    ) -> anyhow::Result<Self> {
        Self::with_agent_bridge(
            context,
            #[cfg(feature = "agent")]
            None,
            input,
            scene_manager,
            ui,
            None,
        )
    }

    pub fn with_agent_bridge(
        context: Pal5ScriptContext,
        #[cfg(feature = "agent")] agent_bridge: Option<Rc<AgentBridge>>,
        input: Rc<RefCell<dyn InputEngine>>,
        scene_manager: ComRc<ISceneManager>,
        ui: Rc<UiManager>,
        entry_script: Option<u32>,
    ) -> anyhow::Result<Self> {
        let world = Pal5WorldRuntime::start_story(context, entry_script)?;
        let free_view = FreeViewController::new(input.clone());

        Ok(Self {
            world,
            #[cfg(feature = "agent")]
            agent_bridge,
            #[cfg(feature = "agent")]
            capture_elapsed: Cell::new(Duration::ZERO),
            debug_cam: Cell::new(false),
            free_view,
            input,
            scene_manager,
            ui,
            return_to_title: None,
            title_water_time: Cell::new(0.0),
        })
    }

    pub(super) fn set_title_return(&mut self, create: impl Fn(f32) -> ComRc<IDirector> + 'static) {
        self.return_to_title = Some(Box::new(create));
    }

    pub(super) fn set_title_water_time(&self, seconds: f32) {
        self.title_water_time.set(seconds);
    }

    /// Clone the shared script-context handle. Used by the loader's
    /// PAL5 agent pump to build the per-command dispatch context.
    pub fn context(&self) -> Rc<RefCell<Pal5ScriptContext>> {
        self.world.context()
    }

    /// Toggle the free-fly debug camera when the `` ` ``/tilde key is
    /// pressed. The shared [`FreeViewController`] drives the existing
    /// scene camera transform in place, so toggling on continues from
    /// wherever the scripted camera last was — no view jump.
    fn handle_debug_cam_toggle(&self) {
        if !self.input.borrow().get_key_state(Key::Tilde).pressed() {
            return;
        }
        let active = !self.debug_cam.get();
        self.debug_cam.set(active);
        if active {
            log::info!("PAL5 debug camera ON — WASD move, Q/E up/down, arrows look, ` to exit");
        } else {
            log::info!("PAL5 debug camera OFF — plot resumes");
        }
    }

    /// On-screen hint while the debug camera is active, plus the live camera
    /// eye position and look-at target so a bad-render viewpoint can be recorded
    /// and reproduced exactly.
    fn draw_debug_cam_overlay(&self) {
        // Read the live scene-camera transform: eye = position, look-at = eye +
        // forward (the camera's local -Z axis, matrix column 2 negated).
        let (eye, look) = self
            .scene_manager
            .scene()
            .map(|scene| {
                let camera = scene.camera();
                let t = camera.transform();
                let m = t.matrix();
                let p = t.position();
                let fwd = Vec3::new(-m[0][2], -m[1][2], -m[2][2]);
                let look = Vec3::add(&p, &Vec3::scalar_mul(100.0, &fwd));
                (p, look)
            })
            .unwrap_or((Vec3::new_zeros(), Vec3::new_zeros()));

        let ui = self.ui.ui();
        ui.window("pal5_debug_cam")
            .position([12.0, 12.0], imgui::Condition::Always)
            .always_auto_resize(true)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .bg_alpha(0.6)
            .build(|| {
                ui.text_colored([0.4, 1.0, 0.4, 1.0], "DEBUG CAMERA (plot frozen)");
                ui.text("WASD move  Q/E up/down  arrows look  ` exit");
                ui.separator();
                ui.text(format!("eye    [{:.1}, {:.1}, {:.1}]", eye.x, eye.y, eye.z));
                ui.text(format!(
                    "target [{:.1}, {:.1}, {:.1}]",
                    look.x, look.y, look.z
                ));
            });
    }
    /// Whether the free-fly debug camera is currently active. Enabled by
    /// either the keyboard toggle (`` ` ``) or the agent server
    /// (`/v1/camera/debug` → `AgentBridge::debug_cam`).
    fn debug_cam_active(&self) -> bool {
        #[cfg(feature = "agent")]
        let remote = self
            .agent_bridge
            .as_ref()
            .map_or(false, |b| b.debug_cam.get());
        #[cfg(not(feature = "agent"))]
        let remote = false;
        self.debug_cam.get() || remote
    }

    #[cfg(feature = "agent")]
    fn publish_capture_clock(&self, advance: bool, dt: f32) {
        let Some(bridge) = &self.agent_bridge else {
            return;
        };
        let clock = if bridge.paused.get() {
            let step = advance.then_some(dt);
            if let Some(step) = step {
                let elapsed = self.capture_elapsed.get();
                self.capture_elapsed
                    .set(elapsed.saturating_add(Duration::from_secs_f32(step)));
            }
            Some(SceneCaptureClock {
                step,
                elapsed: self.capture_elapsed.get(),
            })
        } else {
            self.capture_elapsed.set(Duration::ZERO);
            None
        };
        if let Some(scene) = self.scene_manager.scene() {
            scene.inner::<CoreScene>().set_capture_clock(clock);
        }
    }
}

impl IDirectorImpl for Pal5StoryDirector {
    fn activate(&self) {}

    fn update(&self, delta_sec: f32) -> Option<ComRc<IDirector>> {
        #[cfg(feature = "agent")]
        let (advance, effective_dt) = self
            .agent_bridge
            .as_ref()
            .map_or((true, delta_sec), |b| b.effective_dt(delta_sec));
        #[cfg(not(feature = "agent"))]
        let (advance, effective_dt) = (true, delta_sec);

        // Free-fly debug camera (toggled with `~`): when active, freeze
        // the plot entirely — skip the script context update and the VM
        // so neither the story nor the scripted camera advance — and
        // drive the scene camera manually instead.
        self.handle_debug_cam_toggle();
        if self.debug_cam_active() {
            if let Some(scene) = self.scene_manager.scene() {
                self.free_view.update(scene, delta_sec);
            }
            let context = self.world.context();
            context.borrow_mut().update_camera_effects(effective_dt);
            context.borrow().update_wide_screen();
            self.draw_debug_cam_overlay();
            #[cfg(feature = "agent")]
            self.publish_capture_clock(advance, effective_dt);
            return None;
        }

        if self.return_to_title.is_some() && self.world.context().borrow().game() == GameType::PAL5Q
        {
            self.title_water_time
                .set(self.title_water_time.get() + effective_dt);
        }

        // Fast-forward: collapse any pending Wait / dialog so the VM
        // resumes this frame.
        #[cfg(feature = "agent")]
        let fast_forward = self
            .agent_bridge
            .as_ref()
            .map_or(false, |b| b.fast_forward.get());
        #[cfg(not(feature = "agent"))]
        let fast_forward = false;

        let cutscene_skip = self.input.borrow().get_key_state(Key::Numpad0).pressed();
        let transition =
            match self
                .world
                .step_story(effective_dt, advance, fast_forward, cutscene_skip)
            {
                StoryStepOutcome::Continue => None,
                StoryStepOutcome::RestartRequested => {
                    if let Some(create) = &self.return_to_title {
                        self.world.stop_presentation();
                        self.scene_manager.unload_all_scenes();
                        Some(create(self.title_water_time.get()))
                    } else {
                        log::error!("PAL5: story director has no title return factory");
                        self.world.finish_story_frame(effective_dt);
                        None
                    }
                }
            };
        #[cfg(feature = "agent")]
        self.publish_capture_clock(advance, effective_dt);
        transition
    }

    fn deactivate(&self) {}
}
