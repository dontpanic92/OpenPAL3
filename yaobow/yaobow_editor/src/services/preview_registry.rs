//! Active preview sessions registry + orbit camera state.
//!
//! Each open model tab has at most one `PreviewState`: a private scene
//! holding the loaded entity, an offscreen render target the imgui tab
//! body samples, and orbit-camera state driven by mouse input through
//! `IPreviewSession::tick_camera`. The host's `render_pending_previews`
//! walks the registry every frame and asks the rendering engine to draw
//! each live state's scene into its target before the imgui pass runs.
//!
//! `PreviewRegistry` holds `Weak` refs so dropping the script-side
//! `IPreviewSession` ComRc tears down the session naturally — no
//! explicit unregister step needed.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Instant;

use crosscom::ComRc;
use radiance::comdef::{IScene, ISceneExt};
use radiance::math::Vec3;
use radiance::rendering::{
    ComponentFactory, RenderTarget as EngineRenderTarget, RenderTargetError, RenderingEngine,
};

/// Per-session orbit-camera state. Distances are world units; angles
/// radians.
pub struct OrbitState {
    pub focus: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
}

impl OrbitState {
    pub fn new(focus: Vec3, yaw: f32, pitch: f32, distance: f32) -> Self {
        Self {
            focus,
            yaw,
            pitch,
            distance,
        }
    }

    /// Resulting world-space camera position.
    pub fn eye(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(
            self.focus.x + self.distance * cp * sy,
            self.focus.y + self.distance * sp,
            self.focus.z + self.distance * cp * cy,
        )
    }
}

pub struct PreviewState {
    pub scene: ComRc<IScene>,
    /// Shared with the matching `ScriptedRenderTarget` ComRc so script
    /// resizes and engine renders see the same backing object.
    pub target: Rc<RefCell<Box<dyn EngineRenderTarget>>>,
    pub orbit: RefCell<OrbitState>,
    /// Set by `IPreviewSession::close` to short-circuit further renders;
    /// the registry skips dead states on the next walk.
    pub closed: Cell<bool>,
    pub rendered_extent: Cell<Option<(u32, u32)>>,
    pub last_error: RefCell<Option<String>>,
}

impl PreviewState {
    pub fn preview_texture_id(&self, texture_id: i32) -> i32 {
        if !self.closed.get() && self.rendered_extent.get() == Some(self.target.borrow().extent()) {
            texture_id
        } else {
            0
        }
    }

    pub fn apply_camera(&self) {
        let orbit = self.orbit.borrow();
        let eye = orbit.eye();
        // Keep the projection's aspect ratio synchronized with the
        // target's current pixel extent so resizing the editor tab
        // doesn't squish the rendered model.
        let (tw, th) = self.target.borrow().extent();
        {
            let mut camera = self.scene.camera_mut();
            if tw > 0 && th > 0 {
                camera.set_aspect(tw as f32 / th as f32);
            }
            camera
                .transform_mut()
                .set_position(&eye)
                .look_at(&orbit.focus);
        };
    }
}

/// Host-owned registry of live preview sessions.
#[derive(Default)]
pub struct PreviewRegistry {
    sessions: RefCell<Vec<Weak<PreviewState>>>,
    // The director can close a tab after building UI but before submitting it.
    frame_targets: RefCell<Vec<Rc<RefCell<Box<dyn EngineRenderTarget>>>>>,
    /// Wall-clock timestamp of the previous `render_all` tick. Used to
    /// derive a per-frame `delta_sec` for `IScene::update`, which is
    /// what drives `IComponent::on_updating` for animation components
    /// (e.g. mv3 morph animation via `RoleController`). Reset to
    /// `None` whenever the registry has no live sessions so the next
    /// session starts at dt=0 instead of jumping by the accumulated
    /// idle time.
    last_tick: Cell<Option<Instant>>,
}

/// Upper bound for the per-frame preview tick. Clamps long pauses
/// (alt-tab, debugger break, first frame after a reopen) so animations
/// don't jump several seconds in one step.
const MAX_PREVIEW_DELTA_SEC: f32 = 0.1;

impl PreviewRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, state: &Rc<PreviewState>) {
        self.sessions.borrow_mut().push(Rc::downgrade(state));
    }

    /// Drive each live state's offscreen pass via the rendering engine.
    /// Compacts the internal Vec by dropping dead weak refs. Also
    /// ticks each scene with a wall-clock derived `delta_sec` so
    /// animation components advance — the gameplay path does this via
    /// `CoreRadianceEngine::update -> scene_manager.update`, which the
    /// offscreen preview path deliberately bypasses.
    pub fn render_all(&self, engine: &mut dyn RenderingEngine) {
        let now = Instant::now();
        let delta_sec = match self.last_tick.get() {
            Some(prev) => {
                let dt = now.duration_since(prev).as_secs_f32();
                dt.clamp(0.0, MAX_PREVIEW_DELTA_SEC)
            }
            None => 0.0,
        };
        self.last_tick.set(Some(now));

        let mut survivors: Vec<Weak<PreviewState>> = Vec::new();
        let mut frame_targets = Vec::new();
        let snapshot: Vec<Weak<PreviewState>> = self.sessions.borrow().clone();
        for weak in snapshot {
            let Some(state) = weak.upgrade() else {
                continue;
            };
            frame_targets.push(state.target.clone());
            if state.closed.get() {
                continue;
            }
            state.scene.update(delta_sec);
            state.apply_camera();
            let mut target = state.target.borrow_mut();
            match engine.try_render_scene_to_target(state.scene.clone(), target.as_mut()) {
                Ok(()) => {
                    state.rendered_extent.set(Some(target.extent()));
                    state.last_error.borrow_mut().take();
                }
                Err(RenderTargetError::SurfaceUnavailable) => {}
                Err(error) => {
                    state.rendered_extent.set(None);
                    let message = error.to_string();
                    let mut last_error = state.last_error.borrow_mut();
                    if last_error.as_ref() != Some(&message) {
                        log::warn!("render editor preview: {message}");
                        *last_error = Some(message);
                    }
                }
            }
            // Keep tracking — strong refs elsewhere keep it alive.
            survivors.push(Rc::downgrade(&state));
        }

        let empty = survivors.is_empty();
        *self.sessions.borrow_mut() = survivors;
        *self.frame_targets.borrow_mut() = frame_targets;
        if empty {
            // No live sessions: drop the timestamp so the next opened
            // preview tab gets dt=0 on its first frame instead of a
            // jump proportional to the idle period.
            self.last_tick.set(None);
        }
    }
}

pub(super) fn allocate_preview(
    factory: &dyn ComponentFactory,
    width: u32,
    height: u32,
) -> Option<Box<dyn EngineRenderTarget>> {
    match factory.try_create_preview_target(width, height) {
        Ok(target) => Some(target),
        Err(error) => {
            log::warn!("allocate editor preview: {error}");
            None
        }
    }
}

/// Project orbit input from a single frame onto an `OrbitState`.
///
/// `buttons` bits: 0 = left (orbit), 1 = right (pan), 2 = middle.
/// `dx`/`dy` are pointer-pixel deltas (positive right / down).
/// `wheel` is positive when zooming in.
pub fn tick_orbit(state: &mut OrbitState, dx: f32, dy: f32, wheel: f32, buttons: i32) {
    // Tuneable: ~0.5deg per pixel for orbit, 0.1 world unit per pixel for
    // pan at default distance, 10% distance per wheel unit. All multiplied
    // by current distance for pan so far-away cameras pan faster.
    const ORBIT_RAD_PER_PIXEL: f32 = 0.005;
    const PAN_PER_PIXEL: f32 = 0.001;
    const ZOOM_FACTOR_PER_WHEEL: f32 = 0.9;
    // Clamp pitch just under +/-90deg to avoid gimbal flip.
    const PITCH_LIMIT: f32 = std::f32::consts::FRAC_PI_2 - 0.01;

    if buttons & 0b001 != 0 {
        state.yaw -= dx * ORBIT_RAD_PER_PIXEL;
        state.pitch = (state.pitch + dy * ORBIT_RAD_PER_PIXEL).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    }
    if buttons & 0b010 != 0 {
        // Pan: move focus in the camera's right/up plane. Build a basis
        // from current yaw/pitch and translate `focus` accordingly. The
        // pan speed scales with distance so a far-away camera pans at
        // roughly the same on-screen rate.
        let (sy, cy) = state.yaw.sin_cos();
        let (sp, cp) = state.pitch.sin_cos();
        // Forward (from eye towards focus): -(cp*sy, sp, cp*cy)
        let fwd = Vec3::new(-cp * sy, -sp, -cp * cy);
        // World-up = (0,1,0); right = cross(fwd, up) ; up' = cross(right, fwd)
        let up = Vec3::new(0., 1., 0.);
        let right = Vec3::normalized(&Vec3::cross(&fwd, &up));
        let cam_up = Vec3::normalized(&Vec3::cross(&right, &fwd));
        let scale = PAN_PER_PIXEL * state.distance.max(1.0);
        state.focus = Vec3::new(
            state.focus.x - right.x * dx * scale + cam_up.x * dy * scale,
            state.focus.y - right.y * dx * scale + cam_up.y * dy * scale,
            state.focus.z - right.z * dx * scale + cam_up.z * dy * scale,
        );
    }
    if wheel.abs() > 0.0 {
        // Multiplicative zoom keeps the response stable across very
        // close and very far framings.
        let factor = ZOOM_FACTOR_PER_WHEEL.powf(wheel);
        state.distance = (state.distance * factor).max(0.1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::{
        imgui::ImguiFrame,
        scene::{CoreScene, Viewport},
    };

    struct Target(u32);
    impl EngineRenderTarget for Target {
        fn extent(&self) -> (u32, u32) {
            (self.0, 64)
        }
        fn imgui_texture_id(&self) -> u64 {
            1
        }
        fn resize(&mut self, w: u32, _: u32) {
            self.0 = w;
        }
    }

    struct Engine(Option<RenderTargetError>);
    impl RenderingEngine for Engine {
        fn begin_frame(&mut self) {}
        fn end_frame(&mut self) {}
        fn render(&mut self, _: Option<ComRc<IScene>>, _: Viewport, _: ImguiFrame) {
            unreachable!()
        }
        fn view_extent(&self) -> (u32, u32) {
            unreachable!()
        }
        fn component_factory(&self) -> Rc<dyn ComponentFactory> {
            unreachable!()
        }
        fn try_render_scene_to_target(
            &mut self,
            _: ComRc<IScene>,
            _: &mut dyn EngineRenderTarget,
        ) -> Result<(), RenderTargetError> {
            self.0.take().map_or(Ok(()), Err)
        }
    }

    #[test]
    fn preview_exposes_only_rendered_targets_and_recovers_from_failed_frames() {
        let state = Rc::new(PreviewState {
            scene: CoreScene::create(),
            target: Rc::new(RefCell::new(Box::new(Target(64)))),
            orbit: RefCell::new(OrbitState::new(Vec3::new(0., 0., 0.), 0., 0., 20.)),
            closed: Cell::new(false),
            rendered_extent: Default::default(),
            last_error: Default::default(),
        });
        let registry = PreviewRegistry::new();
        registry.register(&state);
        assert_eq!(state.preview_texture_id(42), 0);
        registry.render_all(&mut Engine(None));
        assert_eq!(state.preview_texture_id(42), 42);
        registry.render_all(&mut Engine(Some(RenderTargetError::SurfaceUnavailable)));
        assert_eq!(state.preview_texture_id(42), 42);
        state.target.borrow_mut().resize(128, 64);
        assert_eq!(state.preview_texture_id(42), 0);
        registry.render_all(&mut Engine(None));
        assert_eq!(state.preview_texture_id(42), 42);
        registry.render_all(&mut Engine(Some(RenderTargetError::WrongBackend)));
        assert_eq!(state.preview_texture_id(42), 0);
        registry.render_all(&mut Engine(None));
        state.closed.set(true);
        assert_eq!(state.preview_texture_id(42), 0);
        let target = Rc::downgrade(&state.target);
        drop(state);
        assert!(
            target.upgrade().is_some(),
            "queued UI may still sample the target"
        );
        registry.render_all(&mut Engine(None));
        assert!(target.upgrade().is_none());
    }
}
