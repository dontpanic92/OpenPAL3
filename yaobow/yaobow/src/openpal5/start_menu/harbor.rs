use std::{cell::RefCell, rc::Rc};

use anyhow::{Context, Result, ensure};
use mini_fs::MiniFs;
use radiance::radiance::CoreRadianceEngine;
use shared::{
    GameType,
    openpal5::{asset_loader::AssetLoader, scene::Pal5Scene, script::ScriptIndex},
};

use super::super::{commands::create_lua_vm, context::Pal5ScriptContext, lua51::Lua51Vm, profile};

const MAP: i32 = 9999;

pub(super) struct HarborScript {
    context: Rc<RefCell<Pal5ScriptContext>>,
    vm: Lua51Vm<Pal5ScriptContext>,
    failed: bool,
}

impl HarborScript {
    pub(super) fn load(
        engine: &CoreRadianceEngine,
        vfs: Rc<MiniFs>,
        map: &mut Option<Pal5Scene>,
        asset_path: &str,
    ) -> Result<Self> {
        ensure!(
            map.as_ref().and_then(Pal5Scene::ground_collision).is_some(),
            "missing title map ground collision"
        );
        let factory = engine.rendering_component_factory();
        let loader = AssetLoader::new(factory.clone(), vfs.clone(), GameType::PAL5Q);
        let entry = loader
            .map_script_id(MAP)
            .context("missing title map script")?;
        let index = Rc::new(ScriptIndex::load(&vfs)?);
        let cycle = profile::game_cycle(GameType::PAL5Q, asset_path);
        let context = Rc::new(RefCell::new(Pal5ScriptContext::new(
            GameType::PAL5Q,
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
        let mut vm = create_lua_vm(context.clone())?;
        vm.start_function("__pal5_loop")?;
        {
            let mut context = context.borrow_mut();
            context.use_title_scene(map.take().context("missing title map")?, MAP);
            context.queue_script(entry);
        }
        let mut harbor = Self {
            context,
            vm,
            failed: false,
        };
        harbor.run_script();
        Ok(harbor)
    }

    pub(super) fn update(&mut self, dt: f32, music: Option<u32>) {
        if self.failed {
            return;
        }
        self.context.borrow_mut().update_title_script(dt, music);
        let runnable = {
            let context = self.context.borrow();
            !context.is_sleeping() && (context.is_script_active() || context.has_pending_script())
        };
        if runnable {
            self.run_script();
        }
    }

    fn run_script(&mut self) {
        match self.vm.execute() {
            Ok(sleep) => self.context.borrow_mut().set_sleep(sleep),
            Err(error) => {
                self.failed = true;
                log::warn!("PAL5Q title script stopped: {error:#}");
            }
        }
    }

    pub(super) fn update_view(&self, dt: f32) {
        self.context.borrow_mut().update_title_view(dt);
    }

    pub(super) fn stop_sounds(&mut self) {
        self.context.borrow_mut().stop_presentation_for_title();
    }
}
