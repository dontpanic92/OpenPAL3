//! Shared, menu-agnostic PAL5 / PAL5Q world + Lua script runtime.
//!
//! Both interactive gameplay (`Pal5StoryDirector`) and passive world views
//! driven by an external camera (such as the PAL5Q harbor backdrop behind
//! `Pal5StartMenuDirector`) run on this runtime rather than maintaining
//! separate Lua VM / script-context wrappers.

use std::cell::RefCell;
use std::rc::Rc;

use anyhow::{Context, Result, ensure};
use mini_fs::MiniFs;
use radiance::radiance::CoreRadianceEngine;
use shared::{
    GameType,
    openpal5::{asset_loader::AssetLoader, scene::Pal5Scene, script::ScriptIndex},
};

use super::commands::create_lua_vm;
use super::context::{Pal5ScriptContext, WorldFrameMode};
use super::lua51::Lua51Vm;
use super::profile;

/// Script id of the canonical "start a new game" entry (`NewGame.lua`).
const NEWGAME_SCRIPT_ID: u32 = 1;
/// Shared Lua helper macros (`macro.lua`, e.g. `fade()`), normally included by
/// `NewGame.lua`. Preloaded at VM startup so loading a save before `NewGame()`
/// runs still has all shared helpers defined in `_G`.
const MACRO_SCRIPT_ID: u32 = 9601;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StoryStepOutcome {
    Continue,
    RestartRequested,
}

pub(super) fn load_story_entry<T>(vm: &Lua51Vm<T>, name: &str, source: &[u8]) -> Result<()> {
    ensure!(
        name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
        "PAL5: invalid story entry function name"
    );
    vm.load_chunk(source, name)?;
    ensure!(
        vm.has_function(name),
        "PAL5: missing story entry function {name}"
    );
    if name != "NewGame" {
        vm.load_chunk(format!("NewGame = {name}").as_bytes(), "DLC entry")?;
    }
    Ok(())
}

pub(super) struct Pal5WorldRuntime {
    vm: RefCell<Lua51Vm<Pal5ScriptContext>>,
    context: Rc<RefCell<Pal5ScriptContext>>,
}

impl Pal5WorldRuntime {
    /// Start an interactive story runtime from `entry_script` (defaults to `NewGame.lua`).
    pub(super) fn start_story(
        context: Pal5ScriptContext,
        entry_script: Option<u32>,
    ) -> Result<Self> {
        let context = Rc::new(RefCell::new(context));
        let mut vm = create_lua_vm(context.clone(), true)?;

        // Preload shared helper macros (`macro.lua`) so save-loads never miss
        // helpers like `fade()` even when `NewGame()` is cancelled before it runs.
        if let Ok((_name, macro_src)) = {
            let c = context.borrow();
            c.script_index()
                .load_source(c.asset_loader().vfs(), MACRO_SCRIPT_ID)
        } {
            if let Err(e) = vm.load_chunk(&macro_src, "script:macro") {
                log::warn!("PAL5: failed to preload macro.lua: {}", e);
            }
        }

        let (name, source) = {
            let c = context.borrow();
            c.script_index().load_source(
                c.asset_loader().vfs(),
                entry_script.unwrap_or(NEWGAME_SCRIPT_ID),
            )?
        };
        load_story_entry(&vm, &name, &source)?;
        vm.start_function("__pal5_main")?;

        Ok(Self {
            vm: RefCell::new(vm),
            context,
        })
    }

    /// Attach an already-loaded `Pal5Scene` for passive execution (external
    /// camera, optional external BGM). Always retains ownership of `scene` so
    /// view updates (`sync_camera_view`) keep working even if the map's script
    /// cannot be started.
    pub(super) fn attach_passive_map(
        engine: &CoreRadianceEngine,
        game: GameType,
        vfs: Rc<MiniFs>,
        asset_path: &str,
        scene: Pal5Scene,
        map_id: i32,
    ) -> Result<Self> {
        let factory = engine.rendering_component_factory();
        let loader = AssetLoader::new(factory.clone(), vfs.clone(), game, asset_path);
        let entry = loader.map_script_id(map_id);
        let has_ground = scene.ground_collision().is_some();
        let index = Rc::new(ScriptIndex::load(&vfs)?);
        let cycle = profile::game_cycle(game, asset_path);
        let context = Rc::new(RefCell::new(Pal5ScriptContext::new(
            game,
            cycle,
            loader,
            index,
            engine.scene_manager().clone(),
            factory,
            engine.rendering_engine(),
            engine.audio_engine(),
            engine.input_engine(),
            engine.ui_manager(),
        )));
        context.borrow_mut().attach_passive_scene(scene, map_id);

        let mut vm = create_lua_vm(context.clone(), false)?;
        let start_result = (|| -> Result<()> {
            ensure!(has_ground, "missing map {map_id} ground collision");
            let entry = entry.with_context(|| format!("missing map {map_id} script"))?;
            vm.start_function("__pal5_loop")?;
            context.borrow_mut().queue_script(entry);
            Ok(())
        })();

        let runtime = Self {
            vm: RefCell::new(vm),
            context,
        };
        match start_result {
            Ok(()) => runtime.execute_script(false),
            Err(error) => {
                log::warn!("PAL5: passive map {map_id} script unavailable: {error:#}");
                runtime.context.borrow_mut().mark_finished();
            }
        }
        Ok(runtime)
    }

    pub(super) fn context(&self) -> Rc<RefCell<Pal5ScriptContext>> {
        self.context.clone()
    }

    pub(super) fn step_story(
        &self,
        dt: f32,
        advance: bool,
        fast_forward: bool,
        cutscene_skip: bool,
    ) -> StoryStepOutcome {
        let mode = WorldFrameMode::Interactive;
        self.context.borrow_mut().begin_world_frame(dt, mode);

        if self.context.borrow().is_finished() {
            self.context.borrow_mut().finish_world_frame(dt, mode);
            return StoryStepOutcome::Continue;
        }

        if fast_forward {
            self.context.borrow_mut().fast_forward_skip();
        } else if advance && cutscene_skip {
            self.context.borrow_mut().request_cutscene_skip();
        }

        if self.context.borrow_mut().take_needs_vm_reset() {
            if let Err(e) = self.vm.borrow_mut().start_function("__pal5_loop") {
                log::error!("PAL5: failed to reset script VM after load: {}", e);
                let mut context = self.context.borrow_mut();
                context.mark_finished();
                context.finish_world_frame(dt, mode);
                return StoryStepOutcome::Continue;
            }
        }

        let should_resume = {
            let c = self.context.borrow();
            advance
                && c.script_ready()
                && !c.is_battle_active()
                && !c.is_choice_active()
                && !c.is_difficulty_picker_active()
        };
        if should_resume {
            self.execute_script(fast_forward);
        }

        let mut context = self.context.borrow_mut();
        if context.take_restart_requested() {
            return StoryStepOutcome::RestartRequested;
        }
        context.finish_world_frame(dt, mode);
        StoryStepOutcome::Continue
    }

    pub(super) fn finish_story_frame(&self, dt: f32) {
        self.context
            .borrow_mut()
            .finish_world_frame(dt, WorldFrameMode::Interactive);
    }

    pub(super) fn step_passive(&self, dt: f32, music: Option<u32>) {
        let mode = WorldFrameMode::Passive { music };
        if !self.context.borrow().is_finished() {
            self.context.borrow_mut().begin_world_frame(dt, mode);
            if self.context.borrow().script_ready() {
                self.execute_script(false);
            }
        }
        self.context.borrow_mut().finish_world_frame(dt, mode);
    }

    pub(super) fn advance_sky(&self, dt: f32) {
        self.context.borrow().advance_sky(dt);
    }

    pub(super) fn advance_water_time(&self, dt: f32) {
        self.context.borrow().advance_water_time(dt);
    }

    pub(super) fn sync_camera_view(&self, dt: f32) {
        self.context.borrow_mut().sync_camera_view(dt);
    }

    pub(super) fn stop_presentation(&self) {
        self.context.borrow_mut().stop_presentation();
    }

    fn execute_script(&self, fast_forward: bool) {
        match self.vm.borrow().execute() {
            Ok(sleep) => {
                let sleep = if fast_forward { 0.0 } else { sleep };
                self.context.borrow_mut().set_sleep(sleep);
            }
            Err(error) => {
                log::warn!("PAL5: script VM stopped: {error:#}");
                self.context.borrow_mut().mark_finished();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn load_story_entry_accepts_newgame_and_aliases_dlc_entries() {
        let vm = Lua51Vm::create(Rc::new(RefCell::new(()))).unwrap();
        load_story_entry(&vm, "NewGame", b"function NewGame() end").unwrap();
        assert!(vm.has_function("NewGame"));

        let dlc_vm = Lua51Vm::create(Rc::new(RefCell::new(()))).unwrap();
        load_story_entry(&dlc_vm, "DLC_Intro", b"function DLC_Intro() end").unwrap();
        assert!(dlc_vm.has_function("DLC_Intro"));
        assert!(dlc_vm.has_function("NewGame"));
    }

    #[test]
    fn load_story_entry_rejects_invalid_or_missing_entry_name() {
        let vm = Lua51Vm::create(Rc::new(RefCell::new(()))).unwrap();
        assert!(load_story_entry(&vm, "1bad", b"function NewGame() end").is_err());
        assert!(load_story_entry(&vm, "bad-name", b"function NewGame() end").is_err());
        assert!(load_story_entry(&vm, "MissingFn", b"function Other() end").is_err());
    }
}
