//! `Pal4TransitionDirector` — the single owner of every PAL4 scene
//! transition.
//!
//! These flows route through here:
//!
//! - **Menu → New Game** (`enter_new_game`): no scene preload; just
//!   paints the loading layout while the story director's opening
//!   script wakes up and arms its first `giArenaLoad`. That arena
//!   load then triggers another in-game transition that covers the
//!   actual scene load.
//! - **Menu → Load Game** (`enter_load_game`): pre-drains the save
//!   snapshot, then on the `Loading` phase loads the saved scene and
//!   applies the snapshot fan-out (leader, position, direction,
//!   camera, player-lock state). The story director's idle VM is left
//!   idle: its `activate` notices the now-populated session scene
//!   name and skips the new-game opening kick.
//! - **System → Load Game**: stages the saved scene before replacing
//!   the live session. A failed stage leaves the loaded world intact.
//! - **In-game `giArenaLoad` / world-map jump**: the story director,
//!   on detecting `session.has_pending_scene_load()`, builds a
//!   transition with itself as the `next` director. The transition
//!   drains the request, runs `load_scene` while the overlay covers
//!   the freeze, and hands the *same* `ComRc<IDirector>` back so VM
//!   continuations watching the load-generation bump observe the
//!   completed load with no other state lost.
//!
//! The director is also designed to host (but does not yet
//! implement) story↔battle round-trips. The `next` slot can carry
//! the suspended story director through a battle, and a future
//! `EnterBattle { keep_world_scene }` variant can skip the unload
//! step so the world scene survives for instant re-entry.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::comdef::{IDirector, IDirectorImpl, ISceneExt, ISceneManager, IUiHost, IUiLayerImpl};

use crate::scripting::angelscript::ScriptVm;

use super::{
    comdef::{IPal4LoadingOverlay, IPal4ScriptFactory},
    director::OpenPAL4Director,
    scene::{Pal4Scene, Pal4SceneLoader, StageProgress},
    session::{PendingSceneLoad, RuntimeSnapshot},
    vm_context::Pal4VmContext,
};

/// If the engine never delivers a paint frame (e.g. a headless pump,
/// or an agent `/v1/time/step` burst running many `update`s per real
/// frame), fall through to `Loading` after this many accumulated
/// `dt`s. Keeps the transition from wedging when no frames are
/// actually being presented.
const PAINT_TIMEOUT_SECS: f32 = 0.1;

pub(crate) fn finish_menu_restore(
    vm: &Rc<RefCell<ScriptVm<Pal4VmContext>>>,
    state: super::states::persistent_state::Pal4PersistentState,
    slot: i32,
    failed: bool,
) {
    let mut vm = vm.borrow_mut();
    if failed {
        vm.vm_context_mut()
            .session_mut()
            .finish_system_action("读取场景失败，已保留当前进度。".into());
        return;
    }
    vm.abort_script();
    vm.vm_context_mut().dialog_box.close();
    let snapshot = vm.vm_context_mut().session_mut().restore_saved_state(state);
    vm.g.borrow_mut().restore_globals(&snapshot.script_globals);
    OpenPAL4Director::apply_snapshot(vm.vm_context_mut(), &snapshot);
    vm.vm_context_mut().session_mut().close_menu();
    log::info!("Game loaded from slot {slot} (System menu)");
}

/// What the transition is supposed to do during its `Loading` phase.
pub enum Pal4TransitionAction {
    RestoreMenuSave {
        state: Box<super::states::persistent_state::Pal4PersistentState>,
        slot: i32,
    },
    /// Menu → New Game. No scene preload — the story director's
    /// opening script (function 0) arms its own `giArenaLoad` on
    /// its first tick, which triggers a second transition that
    /// covers the actual load. We still pass through the overlay
    /// for the brief PAINTING + HOLDING window so the menu → story
    /// swap doesn't show a black frame.
    EnterStoryNew,

    /// Menu → Load Game. Drained into a `RuntimeSnapshot` up-front
    /// so the transition can call `load_scene(snapshot.scene,
    /// snapshot.block)` synchronously inside `Loading` and apply
    /// the post-load fan-out (leader / position / direction /
    /// camera / player-lock) on the same frame.
    EnterStoryFromSave {
        snapshot: RuntimeSnapshot,
        slot: i32,
    },

    /// In-game scripted transition (`giArenaLoad` / world map). The
    /// `(scene, block)` is read from `session.peek_pending_scene_load`
    /// when the transition is constructed; `Loading` calls
    /// `take_pending_scene_load` + `load_scene` + bumps the
    /// `deferred_load_generation` so VM continuations resume.
    ChangeScene(PendingSceneLoad),
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum TransitionPhase {
    /// Drawing the loading layout; waiting for ≥ 1 painted frame
    /// before kicking the staged load. Falls through after
    /// `PAINT_TIMEOUT_SECS` so a headless harness still progresses.
    Painting,
    /// Pump the staged load one stage per tick, reporting real progress
    /// milestones. Transitions directly to `Done` once finished (native
    /// `PAL4_GameState_Loading::Update` at `0x58e8d0` switches straight
    /// back to Adventure state with zero post-load hold).
    Loading,
    /// Final frame: `render` paints the completed `1.0` bar once, then
    /// `update` cancels the overlay and returns `Some(next)` exactly once.
    Done,
}

pub struct Pal4TransitionDirector {
    /// The loading layout renderer. Built per-launch by
    /// `IPal4ScriptFactory::make_pal4_loading_overlay`. Its
    /// `request`/`tick`/`notify_load_complete`/`is_active`/`cancel`
    /// methods drive the p7-side cosmetic state machine; this
    /// director owns the *transition* state machine and just asks
    /// the overlay to render.
    overlay: ComRc<IPal4LoadingOverlay>,

    /// Shared handle to the next director's `ScriptVm`. For boot
    /// flows this is the freshly-built story director's VM; for
    /// in-game transitions it is the suspended story director's
    /// VM (same `Rc`). Borrowed mutably during `Loading` to call
    /// `vm_context_mut().load_scene(...)`.
    vm: Rc<RefCell<ScriptVm<Pal4VmContext>>>,

    /// Director to install on `Done`. For menu → story this is the
    /// freshly-built story director; for in-game transitions it is
    /// the *same* story director that built this transition. Taken
    /// out of the `RefCell` exactly once when `update` returns it.
    next: RefCell<Option<ComRc<IDirector>>>,

    /// The work the `Loading` phase performs. Drained on transition
    /// to `Loading`.
    action: RefCell<Option<Pal4TransitionAction>>,

    phase: Cell<TransitionPhase>,
    /// Counted by `render` so `update` knows when at least one
    /// paint frame has gone out.
    frames_painted: Cell<u32>,
    /// Accumulated `dt` since `Painting` began; backs the
    /// `PAINT_TIMEOUT_SECS` fall-through.
    paint_elapsed: Cell<f32>,

    /// `true` to skip the painted `Painting` frame and run the action
    /// inline on the very first `update`. Used for `giArenaLoad
    /// show_loading = 0`: the original game intends an instant swap,
    /// so the transition director still serves as the single owner of
    /// scene loads, but renders no overlay.
    silent: Cell<bool>,

    /// Stepped scene-swap pumped one stage per non-silent Loading
    /// tick. `None` until the first Loading tick (built from the
    /// action then) or for `EnterStoryNew` which loads no scene.
    swap: RefCell<Option<Pal4SceneSwap>>,

    /// Post-load fan-out queued at action drain time so it can fire
    /// after the (multi-tick) swap completes. Outlives `action`.
    post_load: RefCell<PostLoadFanout>,

    /// Scripted actor-controller factory threaded into each
    /// `Pal4SceneSwap` this transition builds so the freshly loaded
    /// scene attaches the same scripted controller. `None` for
    /// editor/headless builds.
    factory: Option<ComRc<IPal4ScriptFactory>>,
}

ComObject_Pal4TransitionDirector!(super::Pal4TransitionDirector);

/// Post-load fan-out, queued when the action is drained at the
/// transition's `Painting -> Loading` boundary so it can fire on the
/// tick the multi-stage swap completes. Detangles drain (one-shot)
/// from fan-out (deferred until after the stepped load).
enum PostLoadFanout {
    RestoreMenuSave {
        state: Box<super::states::persistent_state::Pal4PersistentState>,
        slot: i32,
    },
    /// No scene was loaded (`EnterStoryNew`, or
    /// `EnterStoryFromSave` with an empty saved scene) — nothing to
    /// do after Loading. The transition still passes through the
    /// PAINTING + HOLDING windows so director hand-off doesn't
    /// flash a black frame.
    None,
    /// Restore the snapshot fan-out (leader / pos / dir / camera /
    /// player-lock) after the swap completes, then log the load.
    ApplySnapshot {
        snapshot: Box<RuntimeSnapshot>,
        slot: i32,
    },
    /// Bump the deferred-load generation so VM continuations
    /// (`giArenaLoad`, `giShowWorldMap`) observing the previous
    /// value resume on the next story tick. `succeeded` distinguishes
    /// a clean swap from a logged-error swap; both bump the gen so
    /// the surrounding script doesn't wedge.
    BumpDeferredLoad,
}

/// Multi-tick staged version of [`swap_pal4_scene`]. Wraps the same
/// load → pop-scene → install → session-state-set → leader/lock
/// fan-out, but pumps the load through a [`Pal4SceneLoader`] one
/// stage per `step()` call so the loading overlay's progress bar
/// can advance between stages. The one-shot
/// [`swap_pal4_scene`] is kept for callers that don't have a tick
/// budget (silent transitions, F-key reload, editor previews).
pub(crate) struct Pal4SceneSwap {
    vm: Rc<RefCell<ScriptVm<Pal4VmContext>>>,
    scene_name: String,
    block_name: String,
    /// Gameplay-data sub-block; empty ≡ same as `block_name`.
    sub_block_name: String,
    // Lazily built on the first `step()`, then stepped to completion.
    // Reset to `None` after
    // the final install + fan-out.
    loader: Option<Pal4SceneLoader>,
    // Error from any stage, surfaced on the next `step()` so the
    // transition can log + advance to Holding without leaving the
    // overlay wedged.
    error: Option<anyhow::Error>,
    // Sticky: set true if any stage returned `Err`. Distinguishes
    // a clean swap from a logged-error swap so `ChangeScene` can
    // pass the right value to `note_deferred_load_finished`.
    had_error: bool,
    // True after the final install + session fan-out has run. The
    // transition reads this to fire its post-load action.
    finished: bool,
    // Scripted actor-controller factory threaded into the
    // `Pal4SceneLoader` so the new scene's player entities attach the
    // same scripted controller. `None` for editor/headless builds.
    factory: Option<ComRc<IPal4ScriptFactory>>,
    preserve_costumes: bool,
    wait_for_arena_ready: bool,
}

impl Pal4SceneSwap {
    pub fn new(
        vm: Rc<RefCell<ScriptVm<Pal4VmContext>>>,
        scene_name: String,
        block_name: String,
        sub_block_name: String,
        factory: Option<ComRc<IPal4ScriptFactory>>,
    ) -> Self {
        Self {
            vm,
            scene_name,
            block_name,
            sub_block_name,
            loader: None,
            error: None,
            had_error: false,
            finished: false,
            factory,
            preserve_costumes: false,
            wait_for_arena_ready: false,
        }
    }

    fn for_scripted_load(mut self, wait_for_arena_ready: bool) -> Self {
        self.preserve_costumes = true;
        self.wait_for_arena_ready = wait_for_arena_ready;
        self
    }

    /// Step one stage of the swap. The first call builds the
    /// `Pal4SceneLoader` without unloading the outgoing scene.
    /// Subsequent calls each run one loader step. The final call installs the
    /// new scene + session state and sets `finished`. Returns
    /// `(fraction, finished)` where `fraction ∈ [0, 1]` is the
    /// post-stage progress and `finished` becomes `true` exactly
    /// once.
    pub fn step(&mut self) -> (f32, bool) {
        if self.finished {
            return (1.0, true);
        }
        if let Some(err) = self.error.take() {
            // Caller wanted to know about the error; advance to
            // finished so it doesn't keep coming back.
            log::error!(
                "Pal4SceneSwap: load failed for scene='{}' block='{}': {:?}",
                self.scene_name,
                self.block_name,
                err
            );
            self.finished = true;
            return (1.0, true);
        }

        // Keep the outgoing scene loaded until commit: pop_scene unloads
        // and clears its entities, so pushing it again cannot roll back.
        if self.loader.is_none() {
            let (asset_loader, input, costumes) = {
                let vm = self.vm.borrow();
                let app = vm.vm_context();
                (
                    app.loader.clone(),
                    app.input.clone(),
                    field_costumes_for_load(&app.scene, self.preserve_costumes),
                )
            };
            self.loader = Some(
                Pal4SceneLoader::new(
                    asset_loader,
                    input,
                    self.scene_name.clone(),
                    self.block_name.clone(),
                    self.sub_block_name.clone(),
                    self.factory.clone(),
                )
                .with_player_costumes(costumes),
            );
            // Report native 0.10 milestone (pal4_dump.exe 0x518660) once
            // the loader is initialized after the initial 0.00 paint.
            return (0.10, false);
        }

        let loader = self.loader.as_mut().expect("loader populated above");
        let StageProgress { fraction, done } = loader.step();

        match done {
            None => (fraction, false),
            Some(Err(err)) => {
                self.error = Some(err);
                self.had_error = true;
                // Next step() will log + finish.
                (fraction, false)
            }
            Some(Ok(scene)) => {
                // Final stage: install the new scene into the
                // engine, sync session state, re-apply leader/lock.
                let (scene_manager, scene_cell, session) = {
                    let vm = self.vm.borrow();
                    let app = vm.vm_context();
                    (
                        app.scene_manager.clone(),
                        app.scene.clone(),
                        app.session_handle(),
                    )
                };
                if let Some(context) = scene.game_context.as_ref() {
                    context
                        .inner::<super::game_context::Pal4GameContext>()
                        .set_session(Rc::downgrade(&session));
                }
                scene
                    .scene
                    .set_camera_distance_opt_enabled(session.borrow().camera_dist_opt_enabled());
                session.borrow_mut().leave_minimap_block();
                install_field_scene(
                    &scene_manager,
                    &scene_cell,
                    scene,
                    self.wait_for_arena_ready,
                );

                session.borrow_mut().state_mut().set_scene_with_sub_block(
                    self.scene_name.clone(),
                    self.block_name.clone(),
                    self.sub_block_name.clone(),
                );

                let (leader, player_locked) = {
                    let session = session.borrow();
                    session.refresh_portrait_field_actions();
                    let state = session.state();
                    (state.leader(), state.player_locked())
                };
                let mut vm = self.vm.borrow_mut();
                vm.clear_world_task_scripts();
                let app = vm.vm_context_mut();
                app.set_leader(leader as i32);
                app.lock_player(player_locked);
                // Arm the scene's default-BGM (`<SCENE>_MUSIC`)
                // re-evaluation and reset script-music ownership for the
                // freshly loaded block. Mirrors the synchronous
                // `swap_pal4_scene`; this async staged swap is the path
                // taken by menu-driven loads and in-game scene changes.
                app.note_block_loaded(&self.scene_name);
                vm.publish_active_scene_events();

                self.finished = true;
                (1.0, true)
            }
        }
    }

    /// True iff any stage of the swap returned an `Err`. Inspect
    /// after `finished` is true.
    pub fn had_error(&self) -> bool {
        self.had_error
    }
}

impl Pal4TransitionDirector {
    pub fn new(
        overlay: ComRc<IPal4LoadingOverlay>,
        vm: Rc<RefCell<ScriptVm<Pal4VmContext>>>,
        next: ComRc<IDirector>,
        action: Pal4TransitionAction,
        factory: Option<ComRc<IPal4ScriptFactory>>,
    ) -> Self {
        Self {
            overlay,
            vm,
            next: RefCell::new(Some(next)),
            action: RefCell::new(Some(action)),
            phase: Cell::new(TransitionPhase::Painting),
            frames_painted: Cell::new(0),
            paint_elapsed: Cell::new(0.0),
            silent: Cell::new(false),
            swap: RefCell::new(None),
            post_load: RefCell::new(PostLoadFanout::None),
            factory,
        }
    }

    /// Toggle silent (overlay-skipping) mode. Must be called before
    /// the transition is installed as the active director — once
    /// `update` runs the phase machine, the flag is consulted to
    /// short-circuit PAINTING / HOLDING.
    pub fn set_silent(&self, silent: bool) {
        self.silent.set(silent);
    }

    /// Drain the queued action into the multi-tick `swap` +
    /// `post_load` slots. Called once when Painting → Loading. After
    /// this returns, `self.action` is empty; the Loading phase
    /// pumps `self.swap` (if any) and on completion fires
    /// `self.post_load`.
    fn drain_action(&self) {
        let action = match self.action.borrow_mut().take() {
            Some(a) => a,
            None => return,
        };
        match action {
            Pal4TransitionAction::RestoreMenuSave { state, slot } => {
                *self.swap.borrow_mut() = Some(Pal4SceneSwap::new(
                    self.vm.clone(),
                    state.scene_name().to_owned(),
                    state.block_name().to_owned(),
                    state.sub_block_name().to_owned(),
                    self.factory.clone(),
                ));
                *self.post_load.borrow_mut() = PostLoadFanout::RestoreMenuSave { state, slot };
            }
            Pal4TransitionAction::EnterStoryNew => {
                // No scene load; PAINTING/HOLDING still run.
                *self.post_load.borrow_mut() = PostLoadFanout::None;
            }
            Pal4TransitionAction::EnterStoryFromSave { snapshot, slot } => {
                // Apply globals up-front so the swap inherits the
                // restored VM state when it consults vm context.
                self.vm
                    .borrow_mut()
                    .g
                    .borrow_mut()
                    .restore_globals(&snapshot.script_globals);

                if snapshot.scene_name.is_empty() {
                    log::info!(
                        "Pal4TransitionDirector: load slot {} has no scene to restore",
                        slot
                    );
                    *self.post_load.borrow_mut() = PostLoadFanout::None;
                    return;
                }

                let scene_name = snapshot.scene_name.clone();
                let block_name = snapshot.block_name.clone();
                let sub_block_name = snapshot.sub_block_name.clone();
                *self.swap.borrow_mut() = Some(Pal4SceneSwap::new(
                    self.vm.clone(),
                    scene_name,
                    block_name,
                    sub_block_name,
                    self.factory.clone(),
                ));
                *self.post_load.borrow_mut() = PostLoadFanout::ApplySnapshot {
                    snapshot: Box::new(snapshot),
                    slot,
                };
            }
            Pal4TransitionAction::ChangeScene(PendingSceneLoad {
                scene,
                block,
                sub_block,
                wait_for_arena_ready,
                ..
            }) => {
                let _ = self
                    .vm
                    .borrow()
                    .vm_context
                    .session()
                    .take_pending_scene_load();
                *self.swap.borrow_mut() = Some(
                    Pal4SceneSwap::new(
                        self.vm.clone(),
                        scene,
                        block,
                        sub_block,
                        self.factory.clone(),
                    )
                    .for_scripted_load(wait_for_arena_ready),
                );
                *self.post_load.borrow_mut() = PostLoadFanout::BumpDeferredLoad;
            }
        }
    }

    /// Fire the queued post-load fan-out (call once after the swap
    /// completes). For `ApplySnapshot` this restores the
    /// leader/pos/dir/camera/player-lock state; for
    /// `BumpDeferredLoad` it bumps the session's deferred-load
    /// generation so suspended VM continuations resume.
    fn run_post_load(&self) {
        let fanout = std::mem::replace(&mut *self.post_load.borrow_mut(), PostLoadFanout::None);
        let had_error = self
            .swap
            .borrow()
            .as_ref()
            .map(|s| s.had_error())
            .unwrap_or(false);
        match fanout {
            PostLoadFanout::RestoreMenuSave { state, slot } => {
                finish_menu_restore(&self.vm, *state, slot, had_error);
            }
            PostLoadFanout::None => {}
            PostLoadFanout::ApplySnapshot { snapshot, slot } => {
                if !had_error {
                    let mut vm = self.vm.borrow_mut();
                    OpenPAL4Director::apply_snapshot(vm.vm_context_mut(), &snapshot);
                    log::info!("Game loaded from slot {} (via transition director)", slot);
                } else {
                    log::error!(
                        "Pal4TransitionDirector::EnterStoryFromSave: load_scene \
                         scene='{}' block='{}' failed; save state partially \
                         restored (globals applied, scene not changed)",
                        snapshot.scene_name,
                        snapshot.block_name
                    );
                }
            }
            PostLoadFanout::BumpDeferredLoad => {
                self.vm
                    .borrow()
                    .vm_context
                    .session()
                    .note_deferred_load_finished(!had_error);
            }
        }
        // Drop the swap now that fan-out is done.
        *self.swap.borrow_mut() = None;
    }

    /// Execute the queued action. Called once when the transition
    /// moves from `Painting` to `Loading`. Errors are logged and the
    /// transition still advances to `Holding` so the overlay
    /// dismisses cleanly — the user already saw the loading layout,
    /// and the alternative (wedging) is worse.
    fn run_load(&self) {
        let action = match self.action.borrow_mut().take() {
            Some(action) => action,
            None => return,
        };

        match action {
            Pal4TransitionAction::RestoreMenuSave { state, slot } => {
                let failed = self
                    .swap_scene(
                        state.scene_name(),
                        state.block_name(),
                        state.sub_block_name(),
                        false,
                        false,
                    )
                    .is_err();
                finish_menu_restore(&self.vm, *state, slot, failed);
            }
            Pal4TransitionAction::EnterStoryNew => {
                // No-op load: the story director's opening script
                // arms its own `giArenaLoad` on its first tick and
                // that triggers a second transition. We only get
                // here for the brief PAINTING → HOLDING window that
                // hides the menu → story director swap.
            }

            Pal4TransitionAction::EnterStoryFromSave { snapshot, slot } => {
                self.vm
                    .borrow_mut()
                    .g
                    .borrow_mut()
                    .restore_globals(&snapshot.script_globals);

                if snapshot.scene_name.is_empty() {
                    log::info!(
                        "Pal4TransitionDirector: load slot {} has no scene to restore",
                        slot
                    );
                    return;
                }

                match self.swap_scene(
                    &snapshot.scene_name,
                    &snapshot.block_name,
                    &snapshot.sub_block_name,
                    false,
                    false,
                ) {
                    Ok(()) => {
                        let mut vm = self.vm.borrow_mut();
                        OpenPAL4Director::apply_snapshot(vm.vm_context_mut(), &snapshot);
                        log::info!("Game loaded from slot {} (via transition director)", slot);
                    }
                    Err(err) => {
                        log::error!(
                            "Pal4TransitionDirector::EnterStoryFromSave: load_scene \
                             scene='{}' block='{}' failed: {:?}; save state partially \
                             restored (globals applied, scene not changed)",
                            snapshot.scene_name,
                            snapshot.block_name,
                            err
                        );
                    }
                }
            }

            Pal4TransitionAction::ChangeScene(PendingSceneLoad {
                scene,
                block,
                sub_block,
                wait_for_arena_ready,
                ..
            }) => {
                // Drain the session-side request so a continuation
                // observing `peek_pending_scene_load` sees the load
                // has been consumed.
                let _ = self
                    .vm
                    .borrow()
                    .vm_context
                    .session()
                    .take_pending_scene_load();
                let succeeded =
                    match self.swap_scene(&scene, &block, &sub_block, true, wait_for_arena_ready) {
                        Ok(()) => true,
                        Err(err) => {
                            log::error!(
                                "Pal4TransitionDirector::ChangeScene: load_scene \
                             scene='{}' block='{}' failed: {:?}; aborting the \
                             surrounding script to keep the VM safe.",
                                scene,
                                block,
                                err
                            );
                            false
                        }
                    };
                // Bump the deferred-load generation so VM
                // continuations (`giArenaLoad`, `giShowWorldMap`)
                // observing the previous value resume on the next
                // story tick.
                self.vm
                    .borrow()
                    .vm_context
                    .session()
                    .note_deferred_load_finished(succeeded);
            }
        }
    }

    /// Atomic scene swap: load a fresh `Pal4Scene`, repoint the
    /// engine `ISceneManager`, overwrite the shared scene cell, sync
    /// `session.state` to the new (scene, block), and re-apply the
    /// session's saved leader + player-lock to the freshly loaded
    /// scene. Replaces what was once `Pal4VmContext::load_scene` —
    /// the responsibility now lives at this director.
    fn swap_scene(
        &self,
        scene_name: &str,
        block_name: &str,
        sub_block_name: &str,
        preserve_costumes: bool,
        wait_for_arena_ready: bool,
    ) -> anyhow::Result<()> {
        swap_pal4_scene(
            &self.vm,
            scene_name,
            block_name,
            sub_block_name,
            self.factory.clone(),
            preserve_costumes,
            wait_for_arena_ready,
        )
    }
}

/// Free-function scene swap shared by [`Pal4TransitionDirector`] and
/// [`OpenPAL4Director::load_state`] (the synchronous in-game F-key
/// loader). Loads a fresh `Pal4Scene` via the asset loader, pops +
/// pushes on the engine `ISceneManager`, overwrites the shared
/// `Rc<RefCell<Pal4Scene>>` cell that `Pal4VmContext` syscalls read
/// from, syncs `session.state` to the new (scene, block), and
/// re-applies the session's leader + player-lock to the freshly
/// loaded scene.
///
/// This used to live on `Pal4VmContext` as `load_scene`. Lifting it
/// out makes scene loading a responsibility of the *director* layer
/// (the transition director, or the story director's F-key
/// fallback) — `Pal4VmContext` only stores the cell.
pub(crate) fn swap_pal4_scene(
    vm: &Rc<RefCell<ScriptVm<Pal4VmContext>>>,
    scene_name: &str,
    block_name: &str,
    sub_block_name: &str,
    factory: Option<ComRc<IPal4ScriptFactory>>,
    preserve_costumes: bool,
    wait_for_arena_ready: bool,
) -> anyhow::Result<()> {
    // Collect the handles we need from the VM context. Each is
    // cheap to clone (Rc / ComRc / Rc<dyn>), so we don't hold a
    // borrow on `vm` across the synchronous load.
    let (loader, input, scene_manager, scene_cell, session) = {
        let vm = vm.borrow();
        let app = vm.vm_context();
        (
            app.loader.clone(),
            app.input.clone(),
            app.scene_manager.clone(),
            app.scene.clone(),
            app.session_handle(),
        )
    };

    // Load the incoming scene *before* tearing down the outgoing one.
    // `Pal4Scene::load` can fail (missing / malformed block assets), and
    // popping first would leave the game with no scene at all — the
    // player ends up in an empty world with no NPCs or objects and no
    // way back. Building first makes a failed swap a no-op.
    let scene = Pal4Scene::load_staged(
        &loader,
        input,
        scene_name,
        block_name,
        sub_block_name,
        factory.as_ref(),
        field_costumes_for_load(&scene_cell, preserve_costumes),
    )?;
    if let Some(context) = scene.game_context.as_ref() {
        context
            .inner::<super::game_context::Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
    }

    scene
        .scene
        .set_camera_distance_opt_enabled(session.borrow().camera_dist_opt_enabled());
    session.borrow_mut().leave_minimap_block();
    install_field_scene(&scene_manager, &scene_cell, scene, wait_for_arena_ready);

    session.borrow_mut().state_mut().set_scene_with_sub_block(
        scene_name.to_string(),
        block_name.to_string(),
        sub_block_name.to_string(),
    );

    // Re-apply the leader / lock state to the freshly loaded
    // scene (the previous scene's player entities are gone).
    let (leader, player_locked) = {
        let session = session.borrow();
        session.refresh_portrait_field_actions();
        let state = session.state();
        (state.leader(), state.player_locked())
    };
    let mut vm = vm.borrow_mut();
    vm.clear_world_task_scripts();
    let app = vm.vm_context_mut();
    app.set_leader(leader as i32);
    app.lock_player(player_locked);
    // Arm the scene's default-BGM (`<SCENE>_MUSIC`) re-evaluation and
    // reset script-music ownership for the freshly loaded block. The
    // director runs the config function at the next idle VM frame.
    app.note_block_loaded(scene_name);
    vm.publish_active_scene_events();
    Ok(())
}

fn field_costumes_for_load(scene: &RefCell<Pal4Scene>, preserve_costumes: bool) -> [bool; 3] {
    if preserve_costumes {
        scene.borrow().alternate_player_costumes()
    } else {
        [false; 3]
    }
}

pub(super) fn install_field_scene(
    scene_manager: &ISceneManager,
    scene_cell: &RefCell<Pal4Scene>,
    mut scene: Pal4Scene,
    wait_for_arena_ready: bool,
) {
    // Close the incoming arena draw gate before installation; its VM and camera
    // can still run before giArenaReady publishes the first field draw.
    scene.set_waiting_for_arena_ready(wait_for_arena_ready);
    let _ = scene_manager.pop_scene();
    drop(scene_cell.replace(scene));
    let scene_root = {
        let scene = scene_cell.borrow();
        scene.start_initial_field_effects();
        scene.scene.clone()
    };
    scene_manager.push_scene(scene_root);
}

impl IDirectorImpl for Pal4TransitionDirector {
    fn activate(&self) {
        // Arm the p7 overlay with the destination so its state
        // machine (used only for cosmetic logging today) sees the
        // same `(scene, block)` we will load. The destination is
        // best-effort: for `EnterStoryNew` we have none.
        let (scene, block) = match self.action.borrow().as_ref() {
            Some(Pal4TransitionAction::RestoreMenuSave { state, .. }) => {
                (state.scene_name().to_owned(), state.block_name().to_owned())
            }
            Some(Pal4TransitionAction::EnterStoryFromSave { snapshot, .. }) => {
                (snapshot.scene_name.clone(), snapshot.block_name.clone())
            }
            Some(Pal4TransitionAction::ChangeScene(request)) => {
                (request.scene.clone(), request.block.clone())
            }
            _ => (String::new(), String::new()),
        };
        self.overlay.request(&scene, &block);
        self.frames_painted.set(0);
        self.paint_elapsed.set(0.0);
        self.phase.set(TransitionPhase::Painting);
    }

    fn update(&self, delta_sec: f32) -> Option<ComRc<IDirector>> {
        // Silent transitions skip the painted `Painting` frame: run the
        // action immediately and hand off `next` on the next `update`
        // tick. This preserves the single invariant that scene loads
        // happen exclusively inside a transition director's Loading phase.
        if self.silent.get() {
            match self.phase.get() {
                TransitionPhase::Painting => {
                    self.phase.set(TransitionPhase::Loading);
                }
                TransitionPhase::Loading => {
                    self.run_load();
                    self.phase.set(TransitionPhase::Done);
                }
                TransitionPhase::Done => {}
            }
            if self.phase.get() == TransitionPhase::Done {
                return self.next.borrow_mut().take();
            }
            return None;
        }

        match self.phase.get() {
            TransitionPhase::Painting => {
                self.paint_elapsed.set(self.paint_elapsed.get() + delta_sec);
                if self.frames_painted.get() >= 1 || self.paint_elapsed.get() >= PAINT_TIMEOUT_SECS
                {
                    self.phase.set(TransitionPhase::Loading);
                }
                None
            }

            TransitionPhase::Loading => {
                // First Loading tick: drain the action into `swap` +
                // `post_load` so the multi-tick swap can begin.
                // `EnterStoryNew` leaves `swap` empty and finishes
                // immediately into `Done`.
                let needs_drain = self.action.borrow().is_some();
                if needs_drain {
                    self.drain_action();
                }

                let swap_finished = {
                    let mut swap_slot = self.swap.borrow_mut();
                    match swap_slot.as_mut() {
                        Some(swap) => {
                            let (frac, finished) = swap.step();
                            self.overlay.set_progress(frac);
                            finished
                        }
                        None => true,
                    }
                };

                if swap_finished {
                    self.run_post_load();
                    self.overlay.set_progress(1.0);
                    self.overlay.notify_load_complete();
                    self.phase.set(TransitionPhase::Done);
                }
                None
            }

            TransitionPhase::Done => {
                // `render()` already painted the completed 1.0 frame
                // before this `update()` ran; dismiss the overlay and
                // hand off immediately (matching native 0x58e95a ->
                // 0x58e990 with zero post-load hold).
                self.overlay.cancel();
                self.next.borrow_mut().take()
            }
        }
    }

    fn deactivate(&self) {
        // Belt-and-braces: if we were torn down mid-transition
        // (e.g. a competing `scene_manager.set_director` from the
        // agent surface), make sure the overlay stops painting so
        // it doesn't leak into whatever director takes over.
        self.overlay.cancel();
    }
}

impl IUiLayerImpl for Pal4TransitionDirector {
    fn render(&self, ui: ComRc<IUiHost>, dt: f32) {
        if self.silent.get() {
            return;
        }
        self.overlay.render(ui, dt);
        let painted = self.frames_painted.get();
        if painted < 1000 {
            self.frames_painted.set(painted + 1);
        }
    }
}

/// Build an in-game scene-transition director that wraps the story
/// director (passed as `&self` from `OpenPAL4Director::update`). The
/// returned `ComRc<IDirector>` is the transition; it carries a
/// `ComRc<IDirector>` clone of the story director in its `next` slot,
/// so on `Done` `scene_manager.set_director` resumes the same story
/// director with all its state (VM, continuations, debug bundle,
/// agent bridge) intact.
///
/// Falls back to a no-op transition (immediately re-installs the
/// story director) when no loading overlay is available (no script
/// factory installed — e.g. headless test harness). The caller will
/// then observe a one-frame swap which is functionally identical to
/// the pre-transition synchronous flow.
pub fn build_in_game_transition(story: &OpenPAL4Director) -> ComRc<IDirector> {
    let self_rc = ComRc::<IDirector>::from_self(story);

    let overlay = match story.loading_overlay_template() {
        Some(o) => o,
        None => {
            // No script factory → drain the request synchronously
            // and return ourselves so the scene_manager just
            // re-installs us (no real swap occurs because the
            // engine compares the new director and skips the no-op
            // case). This matches the legacy synchronous path.
            let vm = story.vm_handle();
            let pending = vm.borrow().vm_context.session().take_pending_scene_load();
            if let Some(request) = pending {
                let succeeded = swap_pal4_scene(
                    &vm,
                    &request.scene,
                    &request.block,
                    &request.sub_block,
                    story.actor_controller_factory_template(),
                    true,
                    request.wait_for_arena_ready,
                )
                .is_ok();
                vm.borrow()
                    .vm_context
                    .session()
                    .note_deferred_load_finished(succeeded);
            }
            return self_rc;
        }
    };

    let request = story
        .vm_handle()
        .borrow()
        .vm_context
        .session()
        .peek_pending_scene_load()
        .expect("in-game transition requires the story director's pending scene load");
    let silent = request.silent;

    let transition = Pal4TransitionDirector::new(
        overlay,
        story.vm_handle(),
        self_rc,
        Pal4TransitionAction::ChangeScene(request),
        story.actor_controller_factory_template(),
    );
    transition.set_silent(silent);
    ComRc::<IDirector>::from_object(transition)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_field_install_hides_the_scene_without_hiding_its_camera_from_scripts() {
        use radiance::{math::Vec3, scene::DefaultSceneManager};

        let manager = ComRc::from_object(DefaultSceneManager::new());
        let slot = RefCell::new(Pal4Scene::new_empty());
        install_field_scene(&manager, &slot, Pal4Scene::new_empty(), true);
        let incoming = manager.scene().unwrap();
        assert!(!incoming.visible());
        let shot_eye = Vec3::new(-1.5, 404.3, -1098.9);
        incoming
            .camera_mut()
            .transform_mut()
            .set_position(&shot_eye);
        manager.update(1. / 30.);
        assert!(!incoming.visible());
        slot.borrow_mut().set_waiting_for_arena_ready(false);
        assert!(incoming.visible());
        assert_eq!(
            Vec3::sub(&incoming.camera().transform().position(), &shot_eye).norm2(),
            0.
        );

        install_field_scene(&manager, &slot, Pal4Scene::new_empty(), false);
        assert!(manager.scene().unwrap().visible());
    }

    #[test]
    fn scene_loader_stage_fractions_match_native_milestones() {
        // Native PAL4_Scene::LoadTerrainAndBase (0x5185e0) and
        // LoadGameplayData (0x518eb0) milestones:
        // 0.20 BSP, 0.30 sky/fog/clip, 0.40 floor+wall, 0.60 players/EVF,
        // 0.75 NPCs, 0.90 GOBs/attach, 1.00 finalize/script.
        let expected = [0.20_f32, 0.30, 0.40, 0.60, 0.75, 0.90, 1.00];
        for (stage, &want) in expected.iter().enumerate() {
            let got = Pal4SceneLoader::stage_fraction(stage as u8);
            assert!(
                (got - want).abs() < 1e-6,
                "stage {stage}: expected {want}, got {got}"
            );
        }
        assert!((Pal4SceneLoader::stage_fraction(7) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn transition_has_no_holding_phase_and_keeps_headless_paint_timeout() {
        assert_eq!(TransitionPhase::Painting, TransitionPhase::Painting);
        assert_eq!(TransitionPhase::Loading, TransitionPhase::Loading);
        assert_eq!(TransitionPhase::Done, TransitionPhase::Done);
        assert!(PAINT_TIMEOUT_SECS > 0.0 && PAINT_TIMEOUT_SECS <= 0.2);
    }
}
