use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::{
    audio::AudioEngine,
    comdef::{IDirector, IDirectorImpl, ISceneManager, IUiHost, IUiLayerImpl},
    input::InputEngine,
    radiance::UiManager,
    rendering::ComponentFactory,
    utils::free_view::FreeViewController,
};
use radiance_scripting::services::{input::InputService, sprite::SpriteUploader};

#[cfg(feature = "agent")]
use crate::agent_common::AgentBridge;
use crate::scripting::lua50_32::{Lua5032Vm, LuaValue};

use super::{
    asset_loader::AssetLoader,
    comdef::{ISwd5ScriptFactory, ISwd5SystemUi, ISwd5UiHost},
    save::{SavedLuaValue, read_slot, write_slot},
    scripting::{RESERVED_GLOBAL_NAMES, SWD5Context, create_lua_vm},
    system_ui::{SystemUiAction, SystemUiMode},
    ui_bridge::Swd5UiHost,
};

pub struct OpenSWD5Director {
    asset_loader: Rc<AssetLoader>,
    vm: RefCell<Lua5032Vm<SWD5Context>>,
    vm_finished: Cell<bool>,
    context: Rc<RefCell<SWD5Context>>,
    ui_host: ComRc<ISwd5UiHost>,
    script_ui: Option<ComRc<ISwd5SystemUi>>,
    // Reserved for free-fly camera control wiring; kept to preserve the
    // controller's lifetime even though no path drives it yet.
    #[allow(dead_code)]
    control: FreeViewController,
    /// Agent-server bridge. `None` for a normal windowed launch;
    /// `Some(_)` when `--swd5 --agent-port` was passed, in which case
    /// `update` honours pause / fixed-step and fast-forward.
    #[cfg(feature = "agent")]
    agent_bridge: Option<Rc<AgentBridge>>,
}

impl OpenSWD5Director {
    pub fn new(
        asset_loader: Rc<AssetLoader>,
        input: Rc<RefCell<dyn InputEngine>>,
        scene_manager: ComRc<ISceneManager>,
        audio_engine: Rc<dyn AudioEngine>,
        component_factory: Rc<dyn ComponentFactory>,
        ui: Rc<UiManager>,
        uploader: Option<SpriteUploader>,
        script_factory: Option<ComRc<ISwd5ScriptFactory>>,
        #[cfg(feature = "agent")] agent_bridge: Option<Rc<AgentBridge>>,
    ) -> Self {
        let context = Rc::new(RefCell::new(SWD5Context::new(
            asset_loader.clone(),
            audio_engine,
            input.clone(),
            component_factory,
            scene_manager,
            ui,
        )));
        let vm = create_lua_vm(&asset_loader, context.clone()).unwrap();
        let ui_host = Swd5UiHost::create(context.clone(), uploader);
        let script_ui = script_factory.map(|factory| {
            let input_service = InputService::create(input.clone());
            factory.make_swd5_system_ui(ui_host.clone(), input_service)
        });

        Self {
            asset_loader,
            vm: RefCell::new(vm),
            vm_finished: Cell::new(false),
            context,
            ui_host,
            script_ui,
            control: FreeViewController::new(input),
            #[cfg(feature = "agent")]
            agent_bridge,
        }
    }

    pub fn reset_to_title(&self) {
        self.context.borrow_mut().reset_to_title();
        if let Ok(fresh_vm) = create_lua_vm(&self.asset_loader, self.context.clone()) {
            *self.vm.borrow_mut() = fresh_vm;
            self.vm_finished.set(false);
        }
    }

    pub fn save_slot(&self, slot: usize) -> anyhow::Result<()> {
        let lua_globals: Vec<(String, SavedLuaValue)> = self
            .script_globals()
            .into_iter()
            .filter_map(|(k, v)| SavedLuaValue::from_lua(&v).map(|sv| (k, sv)))
            .collect();
        let data = self.context.borrow().capture_save_data(lua_globals);
        let app_name = self.asset_loader.game().app_name();
        write_slot(app_name, slot, &data)?;
        let host = self.ui_host.inner::<Swd5UiHost>();
        host.refresh_slots_now();
        host.push_toast(format!("已儲存至存檔 {slot:02}"));
        Ok(())
    }

    pub fn load_slot(&self, slot: usize) -> anyhow::Result<()> {
        let app_name = self.asset_loader.game().app_name();
        let data = read_slot(app_name, slot)?;
        let fresh_vm = create_lua_vm(&self.asset_loader, self.context.clone())?;
        for (name, val) in &data.lua_globals {
            fresh_vm.set_global(name, &val.to_lua());
        }
        *self.vm.borrow_mut() = fresh_vm;
        self.vm_finished.set(true);
        self.context.borrow_mut().restore_save_data(&data)?;
        self.ui_host.inner::<Swd5UiHost>().refresh_slots_now();
        Ok(())
    }

    /// Clone the shared script-context handle. Used by
    /// `Swd5Service::pump_agent` to build the per-command dispatch
    /// context (snapshot reads).
    pub fn context(&self) -> Rc<RefCell<SWD5Context>> {
        self.context.clone()
    }

    pub fn has_script_function(&self, function: &str) -> bool {
        self.vm.borrow().has_function(function)
    }

    /// Start a named global Lua event/talk/trigger function (e.g. `t16`,
    /// `mainevent002`, `Transfer1501`) on a fresh coroutine. Rejects the
    /// call if another coroutine is still active so an in-progress cutscene
    /// is never clobbered mid-yield.
    pub fn start_script(&self, function: &str) -> anyhow::Result<()> {
        if !self.vm_finished.get() {
            anyhow::bail!("cannot start Lua function '{function}' while another script is running");
        }
        let target = {
            let vm = self.vm.borrow();
            if vm.has_function(function) {
                function.to_string()
            } else {
                let lower = function.to_ascii_lowercase();
                if vm.has_function(&lower) {
                    lower
                } else {
                    function.to_string()
                }
            }
        };
        self.vm.borrow_mut().start_function(&target)?;
        self.vm_finished.set(false);
        let mut ctx = self.context.borrow_mut();
        ctx.set_vm_finished(false);
        ctx.sleep(0.);
        Ok(())
    }

    /// Enumerate the Lua global table, dropping the host functions and
    /// stdlib entries listed in
    /// [`RESERVED_GLOBAL_NAMES`](super::scripting::RESERVED_GLOBAL_NAMES)
    /// so only the game's own script state remains. Backs
    /// `/v1/script/globals` for the SWD5 family.
    pub fn script_globals(&self) -> Vec<(String, LuaValue)> {
        self.vm
            .borrow()
            .enumerate_globals()
            .into_iter()
            .filter(|(name, _)| !RESERVED_GLOBAL_NAMES.contains(&name.as_str()))
            .collect()
    }
}

ComObject_OpenSWD5Director!(super::OpenSWD5Director);

impl IUiLayerImpl for OpenSWD5Director {
    fn render(&self, ui: ComRc<IUiHost>, dt: f32) {
        if let Some(script_ui) = self.script_ui.as_ref() {
            script_ui.render(ui, dt);
        }
    }
}

impl IDirectorImpl for OpenSWD5Director {
    fn activate(&self) {}

    fn update(&self, delta_sec: f32) -> Option<ComRc<IDirector>> {
        // Pause / fixed-step gating: when an agent bridge is present
        // and paused, `advance` is false and `effective_dt` is 0, so
        // the script clock freezes until a `/v1/time/step` is queued.
        #[cfg(feature = "agent")]
        let (advance, effective_dt) = self
            .agent_bridge
            .as_ref()
            .map_or((true, delta_sec), |b| b.effective_dt(delta_sec));
        #[cfg(not(feature = "agent"))]
        let (advance, effective_dt) = (true, delta_sec);

        let ui_action = self.ui_host.inner::<Swd5UiHost>().take_action();
        match ui_action {
            SystemUiAction::None => {}
            SystemUiAction::StartNewGame => {
                self.context.borrow_mut().enter_new_game();
            }
            SystemUiAction::PlayMovie(movie_id) => {
                self.context.borrow_mut().play_start_menu_movie(movie_id);
                return None;
            }
            SystemUiAction::SaveGame(slot) => {
                if let Err(e) = self.save_slot(slot) {
                    log::error!("Failed to save SWD5 slot {slot}: {e:?}");
                    self.ui_host
                        .inner::<Swd5UiHost>()
                        .push_toast(format!("儲存失敗：{e}"));
                }
                return None;
            }
            SystemUiAction::LoadGame(slot) => {
                if let Err(e) = self.load_slot(slot) {
                    log::error!("Failed to load SWD5 slot {slot}: {e:?}");
                    self.ui_host
                        .inner::<Swd5UiHost>()
                        .push_toast(format!("讀取失敗：{e}"));
                }
                return None;
            }
            SystemUiAction::ReturnToTitle => {
                self.reset_to_title();
                return None;
            }
            SystemUiAction::ExitApp => {
                std::process::exit(0);
            }
        }

        self.context.borrow_mut().update(effective_dt);

        if self.context.borrow().system_ui_mode() != SystemUiMode::InGame {
            return None;
        }

        // Fast-forward: collapse any pending sleep / message wait so
        // the VM resumes this frame.
        #[cfg(feature = "agent")]
        let fast_forward = self
            .agent_bridge
            .as_ref()
            .map_or(false, |b| b.fast_forward.get());
        #[cfg(not(feature = "agent"))]
        let fast_forward = false;
        if fast_forward {
            self.context.borrow_mut().fast_forward_skip();
        }

        if advance && self.vm_finished.get() {
            if let Some(next_fn) = self.context.borrow_mut().take_pending_script() {
                if let Err(e) = self.start_script(&next_fn) {
                    log::error!("Failed to start queued SWD5 script '{}': {:?}", next_fn, e);
                }
            } else {
                let triggered = self
                    .context
                    .borrow_mut()
                    .update_free_roam(effective_dt, |name| self.vm.borrow().has_function(name));
                if let Some(next_fn) = triggered {
                    if let Err(e) = self.start_script(&next_fn) {
                        log::error!(
                            "Failed to start free-roam SWD5 script '{}': {:?}",
                            next_fn,
                            e
                        );
                    }
                }
            }
        }

        if advance && !self.vm_finished.get() && !self.context.borrow().is_sleeping() {
            let result = self.vm.borrow().execute();
            match result {
                Ok(sleep) => {
                    if self.vm.borrow().is_coroutine_finished() {
                        log::info!("SWD5 script coroutine finished normally");
                        self.vm_finished.set(true);
                        self.context.borrow_mut().set_vm_finished(true);
                    } else {
                        let sleep = if fast_forward { 0. } else { sleep * 0.1 };
                        self.context.borrow_mut().sleep(sleep);
                    }
                }
                Err(e) => {
                    log::error!("SWD5 script coroutine error: {:?}", e);
                    self.vm_finished.set(true);
                    self.context.borrow_mut().set_vm_finished(true);
                }
            }
        }

        None
    }

    fn deactivate(&self) {}
}
