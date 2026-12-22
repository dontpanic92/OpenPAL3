use std::{cell::RefCell, rc::Rc};

use anyhow::{Context, Result};
use crosscom::ComRc;
use mini_fs::MiniFs;
use radiance::{
    comdef::{IEntityExt, IScene, ISceneExt},
    components::collision::bake_entity_collider,
    math::Transform,
    radiance::CoreRadianceEngine,
    utils::ray_casting::RayCaster,
};
use shared::{
    GameType,
    openpal5::{asset_loader::AssetLoader, script::ScriptIndex},
    scripting::lua50_32::Lua5032Vm,
};

use super::super::{commands::create_lua_vm, context::Pal5ScriptContext, profile};

const MAP: i32 = 9999;
const DOCK_MODEL: &str = "/Model/BuildingP5W/jianzhu/jz_mingzhou_matou.dff";

pub(super) struct HarborScript {
    context: Rc<RefCell<Pal5ScriptContext>>,
    vm: Lua5032Vm<Pal5ScriptContext>,
    failed: bool,
}

impl HarborScript {
    pub(super) fn load(
        engine: &CoreRadianceEngine,
        vfs: Rc<MiniFs>,
        scene: ComRc<IScene>,
        asset_path: &str,
    ) -> Result<Self> {
        let factory = engine.rendering_component_factory();
        let loader = AssetLoader::new(factory.clone(), vfs.clone(), GameType::PAL5Q);
        let entry = loader
            .map_script_id(MAP)
            .context("missing title map script")?;
        let index = Rc::new(ScriptIndex::load(&vfs)?);
        let cycle = profile::game_cycle(GameType::PAL5Q, asset_path);
        let dock = scene
            .entities()
            .into_iter()
            .find(|entity| entity.name().eq_ignore_ascii_case(DOCK_MODEL))
            .context("missing title dock model")?;
        dock.update_world_transform(&Transform::new());
        let mut collider = RayCaster::new();
        bake_entity_collider(&mut collider, &dock);
        let mut context = Pal5ScriptContext::new(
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
        );
        context.use_title_scene(scene, MAP, Some(collider));
        context.queue_script(entry);
        let context = Rc::new(RefCell::new(context));
        let mut vm = create_lua_vm(context.clone())?;
        vm.start_function("__pal5_loop")?;
        let sleep = vm.execute()?;
        context.borrow_mut().set_sleep(sleep);
        Ok(Self {
            context,
            vm,
            failed: false,
        })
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
            match self.vm.execute() {
                Ok(sleep) => self.context.borrow_mut().set_sleep(sleep),
                Err(error) => {
                    self.failed = true;
                    log::warn!("PAL5Q title script stopped: {error:#}");
                }
            }
        }
    }

    pub(super) fn stop_sounds(&mut self) {
        self.context.borrow_mut().stop_presentation_for_title();
    }

    #[cfg(all(test, windows))]
    pub(super) fn assert_installed_callbacks(&mut self) {
        assert!(
            self.context
                .borrow()
                .npc_playback(527)
                .unwrap()
                .1
                .contains(&3922)
        );
        let mut sailing = false;
        for frame in 1..=120 {
            let music = if (9..=12).contains(&frame) {
                None
            } else {
                Some(super::audio::PREQUEL_TITLE_TRACK)
            };
            self.update(0.25, music);
            let context = self.context.borrow();
            match frame {
                4 => assert_eq!(
                    context.script_sound_count(),
                    0,
                    "wave played on the first tick"
                ),
                8 => assert_eq!(
                    context.script_sound_count(),
                    1,
                    "wave did not play on the second tick"
                ),
                12 => assert_eq!(
                    context.script_sound_count(),
                    0,
                    "wave did not stop with alternate music"
                ),
                28 => assert_eq!(
                    context.script_sound_count(),
                    1,
                    "wave did not resume on the original phase"
                ),
                _ => {}
            }
            let (clip, effects) = context.npc_playback(527).unwrap();
            if clip == Some(1) {
                assert!(effects.contains(&3921));
                assert!(!effects.contains(&3922));
                sailing = true;
            }
        }
        assert!(!self.failed);
        assert!(sailing, "the retail timer did not start the sailing clip");
    }
}
