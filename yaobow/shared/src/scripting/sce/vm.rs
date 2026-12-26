use crate::openpal3::asset_manager::AssetManager;
use crate::openpal3::loaders::sce_loader::SceFile;
use crate::openpal3::states::global_state::{FopState, GlobalState};
use crate::openpal3::{
    comdef::IScnSceneComponent,
    directors::SceneManagerExtensions,
    scene::{CameraTweenTarget, ScnScene},
};
#[cfg(test)]
use crate::scripting::sce::SceCommandDebug;

use super::{SceCommand, SceState, commands::*, emote::SceCommandRoleEmote};
use crosscom::ComRc;
use log::{debug, error};
use radiance::comdef::{IDirector, ISceneExt, ISceneManager};
use radiance::radiance::UiManager;
use radiance::{audio::AudioEngine, input::InputEngine, math::Vec3};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

pub struct SceExecutionOptions {
    pub proc_hooks: Vec<Box<dyn SceProcHooks>>,
}

pub trait SceProcHooks {
    fn proc_begin(&self, sce_name: &str, proc_id: u32, global_state: &mut GlobalState);
    fn proc_end(&self, sce_name: &str, proc_id: u32, global_state: &mut GlobalState);
}

fn issue_commands(
    mut next: impl FnMut() -> Option<(Box<dyn SceCommand>, bool, i32)>,
) -> Vec<Box<dyn SceCommand>> {
    let mut tasks = vec![];
    while let Some((cmd, completed, run_mode)) = next() {
        let blocks_script = cmd.blocks_script();
        if !completed {
            tasks.push(cmd);
            if blocks_script {
                break;
            }
        }
        // Restoring mode 1 joins the preceding parallel batch even though
        // ScriptRunMode itself completes immediately.
        if run_mode == 1 && !tasks.is_empty() {
            break;
        }
    }
    tasks
}

pub struct SceVm {
    state: SceState,
    active_commands: Vec<Box<dyn SceCommand>>,
    ui: Rc<UiManager>,
    scene_manager: ComRc<ISceneManager>,
}

impl SceVm {
    pub fn has_active_script(&self) -> bool {
        self.state.completion_pending()
            || self.state.context().is_running()
            || !self.active_commands.is_empty()
    }

    pub fn has_tracked_script(&self) -> bool {
        self.state.context().has_tracked_script()
    }

    pub fn is_instance_alive(&self, id: ScriptInstanceId) -> bool {
        self.state.context().is_instance_alive(id)
    }

    pub fn tracked_instance_ids(&self) -> Vec<ScriptInstanceId> {
        self.state.context().tracked_instance_ids()
    }

    pub fn is_busy(&self) -> bool {
        self.state.global_state().story_battle().suspended()
            || !self.state.global_state().adv_input_enabled()
            || self.has_active_script()
    }

    pub fn new(
        audio_engine: Rc<dyn AudioEngine>,
        input_engine: Rc<RefCell<dyn InputEngine>>,
        ui: Rc<UiManager>,
        scene_manager: ComRc<ISceneManager>,
        sce: SceFile,
        sce_name: String,
        asset_mgr: Rc<AssetManager>,
        global_state: GlobalState,
        options: Option<SceExecutionOptions>,
        dialog_renderer: ComRc<crate::openpal3::comdef::IPal3DialogRenderer>,
        status_renderer: ComRc<crate::openpal3::comdef::IPal3StatusRenderer>,
        fades: Rc<RefCell<super::fade::FadeController>>,
    ) -> Self {
        let state = SceState::new(
            input_engine.clone(),
            audio_engine.clone(),
            ui.clone(),
            asset_mgr.clone(),
            Rc::new(sce),
            sce_name,
            global_state,
            options,
            dialog_renderer,
            status_renderer,
            fades,
        );

        Self {
            state,
            active_commands: vec![],
            ui,
            scene_manager,
        }
    }

    pub fn update(&mut self, delta_sec: f32) -> Option<ComRc<IDirector>> {
        self.state.stop_closed_justice_book_music();
        self.state.global_state_mut().update(delta_sec);
        if self.state.completion_pending() {
            self.state.global_state_mut().set_adv_input_enabled(false);
            self.state.update_completion(self.ui.ui(), delta_sec);
            return None;
        }
        if self.state.global_state().story_battle().suspended() {
            return None;
        }
        if self.state.update_compose_donate() {
            self.state.global_state_mut().set_adv_input_enabled(false);
            return None;
        }
        self.state.update_chat_rest(delta_sec);
        let pal3a = self.state.asset_mgr().game() == crate::GameType::PAL3A;
        let inn_transitioning = self.state.draw_inn_transition();
        if pal3a && inn_transitioning {
            self.state.global_state_mut().set_adv_input_enabled(false);
            return None;
        }
        self.state.update_world_map(delta_sec);
        if !self.state.asset_mgr().game().is_pal3_family() {
            self.draw_curtain();
        }

        let ui = self.ui.ui();
        if pal3a {
            self.state
                .context_mut()
                .retain_pal3a_camera_scene(self.scene_manager.scn_scene().as_ref());
        }
        if !self.active_commands.is_empty() {
            let state = &mut self.state;
            self.active_commands
                .retain_mut(|cmd| !cmd.update(self.scene_manager.clone(), ui, state, delta_sec));
        }
        if !self.state.context().is_running() {
            self.render_family_effects(delta_sec);
            let inn_open = self.state.chat_rest_open();
            if self.active_commands.is_empty() {
                if self.state.world_map_open() || inn_open {
                    self.state.global_state_mut().set_adv_input_enabled(false);
                } else {
                    self.state.global_state_mut().set_adv_input_enabled(true);
                    self.state
                        .render_status(delta_sec, self.scene_manager.clone());
                }
            } else {
                if inn_open {
                    self.state.global_state_mut().set_adv_input_enabled(false);
                }
                self.state.render_script_overlays(delta_sec);
            }
            return None;
        }
        // PAL3 4323c0 / PAL3A 43b0cb snapshot the registry at frame entry.
        // Call16 children first tick next frame, in insertion order.
        let snapshot = self.state.context().snapshot_instance_ids();
        for id in snapshot {
            let Some(mut tasks) = self.state.context_mut().take_instance_tasks(id) else {
                continue;
            };
            let camera_blocked = pal3a && self.state.context().pal3a_camera_blocks_instance(id);
            self.state.context_mut().set_active_instance(Some(id));
            if !tasks.is_empty() {
                if let Some(index) = tasks.iter().position(|cmd| cmd.blocks_script()) {
                    if tasks[index].update(
                        self.scene_manager.clone(),
                        ui,
                        &mut self.state,
                        delta_sec,
                    ) {
                        tasks.remove(index);
                    }
                } else {
                    let state = &mut self.state;
                    tasks.retain_mut(|cmd| {
                        !cmd.update(self.scene_manager.clone(), ui, state, delta_sec)
                    });
                }
                // PAL3 4322c0 resumes bytecode on the tick after the last task retires.
            } else if !camera_blocked {
                tasks = issue_commands(|| {
                    let mut cmd = self.state.get_next_cmd_for_instance(id)?;
                    cmd.initialize(self.scene_manager.clone(), &mut self.state);
                    let completed =
                        cmd.update(self.scene_manager.clone(), ui, &mut self.state, delta_sec);
                    if pal3a && self.state.context().pal3a_camera_blocks_instance(id) {
                        return None;
                    }
                    Some((cmd, completed, self.state.run_mode()))
                });
            }
            self.state.context_mut().set_active_instance(None);
            self.state.context_mut().restore_instance_tasks(id, tasks);
            if pal3a {
                let scene = self.scene_manager.scn_scene();
                let delta = if self.state.fast_forward() {
                    f32::INFINITY
                } else {
                    delta_sec
                };
                self.state.context_mut().tick_pal3a_camera_tasks(
                    id,
                    scene.as_ref(),
                    camera_blocked,
                    delta,
                );
            }
        }

        self.render_family_effects(delta_sec);
        if self.state.completion_pending() {
            self.state.global_state_mut().set_adv_input_enabled(false);
        } else if !self.state.context().is_running() && self.active_commands.is_empty() {
            let inn_open = self.state.chat_rest_open();
            self.state
                .global_state_mut()
                .set_adv_input_enabled(!inn_open);
            if !inn_open {
                self.state
                    .render_status(delta_sec, self.scene_manager.clone());
            }
        } else {
            if self.state.chat_rest_open() {
                self.state.global_state_mut().set_adv_input_enabled(false);
            }
            self.state.render_script_overlays(delta_sec);
        }
        None
    }

    fn render_family_effects(&mut self, delta: f32) {
        if !self.state.asset_mgr().game().is_pal3_family() {
            return;
        }
        self.state.render_screen_effects();
        let scene = self.scene_manager.scene();
        let camera = scene.as_ref().map(|scene| scene.camera());
        self.state.render_weather(delta, camera.as_deref());
    }

    fn draw_curtain(&mut self) {
        let curtain = self.state().curtain();
        if curtain == 0. {
            return;
        }

        self.state_mut().render_curtain();
    }

    pub fn call_proc(&mut self, proc_id: u32) {
        self.state.call_proc(proc_id)
    }

    pub(crate) fn try_start_nav_proc(&mut self, poll: impl FnOnce() -> Option<u32>) {
        if let Some((proc_id, id)) = self
            .state
            .context
            .try_start_nav_proc(poll, &mut self.state.global_state)
        {
            debug!("Navigation started SCE proc {proc_id} (instance {id:?})");
        }
    }

    pub(crate) fn start_interaction_proc(&mut self, proc_id: u32) -> Option<ScriptInstanceId> {
        self.state
            .context
            .spawn_instance(proc_id, true, &mut self.state.global_state)
    }

    pub fn state(&self) -> &SceState {
        &self.state
    }

    pub fn is_loading(&self) -> bool {
        self.active_commands.iter().any(|cmd| cmd.loads_scene())
            || self
                .state
                .context()
                .any_instance_task(|cmd| cmd.loads_scene())
    }

    pub fn state_mut(&mut self) -> &mut SceState {
        &mut self.state
    }

    pub fn global_state(&self) -> &GlobalState {
        &self.state.global_state
    }

    pub fn global_state_mut(&mut self) -> &mut GlobalState {
        &mut self.state.global_state
    }
}

macro_rules! command {
    ($self: ident, $cmd_name: ident $(, $param_names: ident : $param_types: ident)* $(,)*) => {
        command! {@reverse_arg $self, $cmd_name $(, $param_names : $param_types)* [] [$(, $param_names)*]}
    };

    (@reverse_arg $self: ident, $cmd_name: ident, $param_name: ident : $param_type: ident $(, $param_names: ident : $param_types: ident)* [$(, $reversed_names: ident : $reversed_types: ident)*] [$(, $asc_param_names :ident)*]) => {
        command! {@reverse_arg $self, $cmd_name $(, $param_names : $param_types)* [, $param_name : $param_type $(, $reversed_names : $reversed_types)*] [$(, $asc_param_names)*]}
    };

    (@reverse_arg $self: ident, $cmd_name: ident [$(, $reversed_names: ident : $reversed_types: ident)*] [$(, $asc_param_names :ident)*]) => {
        command! {@inner $self, $cmd_name $(, $reversed_names : $reversed_types)* [] [$(, $asc_param_names)*]}
    };

    (@inner $self: ident, $cmd_name: ident $(, $param_names: ident : $param_types: ident)* [$(, $evaluated: ident)*] [$(, $asc_param_names :ident)*]) => {
        {
            $(let $param_names = data_read::$param_types($self);)*
            debug!(concat!("{} ", $(concat!("{", stringify!($asc_param_names), ":?} "), )*), stringify!($cmd_name), $($asc_param_names=$asc_param_names, )*);
            Some(Box::new($cmd_name::new($($asc_param_names),*)))
        }
    };
}

pub struct SceProcContext {
    sce: Rc<SceFile>,
    proc_id: u32,
    program_counter: usize,
    local_vars: HashMap<i16, i32>,
    dlgsel: i32,
    timesel: i32,
    fop_state: FopState,
    run_mode: u8,
    pal3a_camera_tasks: Vec<(ComRc<IScnSceneComponent>, bool)>,
}

#[cfg(test)]
mod guide_tests {
    use super::*;
    use crate::openpal3::loaders::sce_loader::{SceProc, SceProcHeader};

    #[test]
    fn shipped_guide_opcode_reads_three_reversed_operands_and_finishes() {
        let name = "_YLF_m01_1".to_string();
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 2102,
                offset: 0,
                name: name.clone(),
            }],
            procs: HashMap::from([(
                2102,
                SceProc {
                    id: 2102,
                    name,
                    local_vars: vec![],
                    inst: vec![154, 0, 0, 0, 19, 1, 0, 0, 193, 0, 0, 0, 0, 0, 0, 0],
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 2102);
        let command = context.get_next_cmd().unwrap();
        assert_eq!(
            command.debug(),
            "SceCommandGuideBee { layer: 0, x: 193, z: 275 }"
        );
        assert_eq!(context.program_counter, 16);
        assert!(context.get_next_cmd().is_none());
    }
}

#[cfg(test)]
mod camera_tests {
    use super::*;
    use crate::openpal3::loaders::sce_loader::{SceProc, SceProcHeader};

    fn pal3_context(inst: Vec<u8>) -> SceProcContext {
        SceProcContext::new_from_id(
            Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1602,
                    offset: 0,
                    name: "focus".into(),
                }],
                procs: HashMap::from([(
                    1602,
                    SceProc {
                        id: 1602,
                        name: "focus".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            }),
            1602,
        )
    }

    #[test]
    fn shipped_sluice_object_moves_decode_in_operand_order() {
        // M01/1 procedure 500, commands at byte offsets 64 and 148.
        let mut context = pal3_context(vec![
            90, 0, 0, 0, 0, 0, 0xc0, 0x3f, 0, 0, 0x8c, 0xc2, 0, 0, 0, 0, 0, 0, 0, 0, 22, 0, 0, 0,
            90, 0, 0, 0, 0x0a, 0xd7, 0x23, 0x3c, 0, 0, 0x16, 0x43, 0, 0, 0, 0, 0, 0, 0, 0, 22, 0,
            0, 0,
        ]);
        for (z, duration) in [(-70.0f32, 1.5f32), (150.0, 0.01)] {
            assert_eq!(
                context.get_next_cmd().unwrap().debug(),
                format!(
                    "SceCommandObjectMove {{ id: 22, offset: Vec3 {{ x: 0.0, y: 0.0, z: {z:?} }}, duration: {duration:?} }}"
                ),
            );
        }
        assert!(context.get_next_cmd().is_none());
    }

    #[test]
    fn shipped_pal3a_water_platform_decodes_without_pal3_vm_overrides() {
        // M07 procedure 1301, starting at its point focus.
        let words = [
            188,
            0,
            (-306.6_f32).to_bits(),
            0,
            (-557.05_f32).to_bits(),
            2,
            2,
            1,
            3_f32.to_bits(),
            90,
            2_f32.to_bits(),
            8.3_f32.to_bits(),
            0,
            625_f32.to_bits(),
            6,
            2,
            1,
            189,
            1,
        ];
        let mut context = pal3_context(words.into_iter().flat_map(u32::to_le_bytes).collect());
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandCameraControl::Pal3aFocus {
                point: Some(Vec3::new(-557.05, 0., -306.6)),
                input_enabled: false,
            }
            .debug()
        );
        assert!(context.decode_next_cmd(true).is_some());
        assert!(context.decode_next_cmd(true).is_some());
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            "SceCommandObjectMove { id: 6, offset: Vec3 { x: 625.0, y: 0.0, z: 8.3 }, duration: 2.0 }"
        );
        assert!(context.decode_next_cmd(true).is_some());
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandCameraControl::Pal3aFocus {
                point: None,
                input_enabled: true,
            }
            .debug()
        );
        assert!(context.decode_next_cmd(true).is_none());
    }

    #[test]
    fn pal3a_opcode_181_consumes_each_float_reference_layout() {
        for flags in 0..16_u16 {
            let mut inst = Vec::new();
            inst.extend(181_u16.to_le_bytes());
            inst.extend(flags.to_le_bytes());
            let args = [
                (8, 702.7_f32, 2_i16),
                (4, -588.62, -3),
                (2, 806.15, 4),
                (1, -586.85, -5),
            ]
            .map(|(bit, value, reference)| {
                if flags & bit != 0 {
                    inst.extend(reference.to_le_bytes());
                    ScalarOperand::Variable(reference)
                } else {
                    inst.extend(value.to_le_bytes());
                    ScalarOperand::Literal(value.to_bits() as i32)
                }
            });
            let end = inst.len();
            inst.extend([2, 0, 0, 0, 1, 0, 0, 0]);
            let mut context = pal3_context(inst);
            assert_eq!(
                context.decode_next_cmd(true).unwrap().debug(),
                SceCommandCameraDirection(args).debug()
            );
            assert_eq!(context.program_counter, end);
            assert!(context.decode_next_cmd(true).is_some());
        }
    }

    #[test]
    fn object_focus_consumes_one_operand_before_the_next_shipped_command() {
        // Q05 procedure 1602: CameraFocusObject(60), then the sound opcode.
        let mut context = pal3_context(vec![251, 0, 0, 0, 60, 0, 0, 0, 79, 0, 0, 0]);
        assert_eq!(context.get_next_cmd().unwrap().debug(), "FocusObject(60)");
        assert_eq!(context.program_counter, 8);
    }

    #[test]
    fn shipped_rotate_and_push_decode_as_consecutive_native_tweens() {
        // Q05 procedure 511: rotate (-33.54, -42.68), then push to 1268.
        let mut context = pal3_context(vec![
            0x21, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0x40, 0x52, 0xb8, 0x2a, 0xc2, 0xf6, 0x28, 0x06,
            0xc2, 0x20, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0xa0, 0x40, 0, 0x80, 0x9e, 0x44,
        ]);
        assert_eq!(
            context.get_next_cmd().unwrap().debug(),
            SceCommandCameraTween::new(
                CameraTweenTarget::Orbit {
                    yaw: -33.54_f32.to_radians(),
                    pitch: -42.68_f32.to_radians(),
                },
                2.,
                1,
            )
            .debug()
        );
        assert_eq!(context.program_counter, 20);
        assert_eq!(
            context.get_next_cmd().unwrap().debug(),
            SceCommandCameraTween::new(CameraTweenTarget::Distance(1268.), 5., 1).debug()
        );
        assert!(context.get_next_cmd().is_none());
    }

    #[test]
    fn pal3a_camera_tweens_consume_wait_flag_before_easing() {
        for (opcode, operands, target) in [
            (32_i16, &[400.][..], CameraTweenTarget::Distance(400.)),
            (
                33,
                &[-15., 30.],
                CameraTweenTarget::Orbit {
                    yaw: 30_f32.to_radians(),
                    pitch: -15_f32.to_radians(),
                },
            ),
            (
                34,
                &[6., 5., 4.],
                CameraTweenTarget::Eye(Vec3::new(4., 5., 6.)),
            ),
            (
                35,
                &[-15., 30.],
                CameraTweenTarget::Wag {
                    yaw: 30_f32.to_radians(),
                    pitch: -15_f32.to_radians(),
                },
            ),
        ] {
            for wait in [-1_i32, 0, 1] {
                let mut inst = Vec::new();
                inst.extend(opcode.to_le_bytes());
                inst.extend(0_i16.to_le_bytes());
                inst.extend(wait.to_le_bytes());
                inst.extend(1_i32.to_le_bytes());
                inst.extend(2.5_f32.to_le_bytes());
                for value in operands {
                    inst.extend(f32::to_le_bytes(*value));
                }
                let next = inst.len();
                inst.extend([27, 0, 0, 0, 1, 0, 0, 0]);
                let mut context = pal3_context(inst);
                assert_eq!(
                    context.decode_next_cmd(true).unwrap().debug(),
                    SceCommandCameraTween::new(target, 2.5, 1)
                        .with_pal3a_wait(Some(wait > 0))
                        .debug()
                );
                assert_eq!(context.program_counter, next);
                assert_eq!(
                    context.decode_next_cmd(true).unwrap().debug(),
                    "SceCommandRoleInput { enable_input: 1 }"
                );
            }
        }
    }

    #[test]
    fn pal3a_camera_work_waits_only_when_registered_blocking_and_keeps_its_owner() {
        use crate::{GameType, openpal3::scene::encounter_owner_fixture};

        let scene: ComRc<IScnSceneComponent> =
            ComRc::from_object(encounter_owner_fixture(GameType::PAL3A).0);
        let camera = scene.inner::<ScnScene>();
        let start = || {
            camera.start_camera_tween(Vec3::new_zeros(), CameraTweenTarget::Distance(400.), 0.5, 0);
        };
        let owner = pal3_context(vec![]);
        let sce = owner.sce.clone();
        let mut context = SceExecutionContext::new(sce.clone(), "camera".into(), None);
        context.enable_pal3a();
        let owner = context.push_test_proc(owner);

        start();
        context.register_pal3a_camera_task(scene.clone(), true);
        assert!(context.pal3a_camera_blocks_instance(owner));
        let other = context.push_test_proc(SceProcContext::new_from_id(sce.clone(), 1602));
        assert!(context.pal3a_camera_blocks_instance(owner));
        assert!(!context.pal3a_camera_blocks_instance(other));
        context.instances.pop();
        context.tick_pal3a_camera_tasks(owner, Some(&scene), false, 0.5);
        context.tick_pal3a_camera_tasks(owner, Some(&scene), true, 0.5);
        assert!(context.pal3a_camera_blocks_instance(owner));
        context.tick_pal3a_camera_tasks(owner, Some(&scene), true, 0.5);
        assert!(!context.pal3a_camera_blocks_instance(owner));

        start();
        context.register_pal3a_camera_task(scene.clone(), false);
        assert!(!context.pal3a_camera_blocks_instance(owner));
        let other = context.push_test_proc(SceProcContext::new_from_id(sce.clone(), 1602));
        context.clear_pal3a_detached_camera_tasks();
        context.tick_pal3a_camera_tasks(other, Some(&scene), false, 0.5);
        context.tick_pal3a_camera_tasks(owner, Some(&scene), false, 0.5);
        assert!(!camera.step_camera_tween(0.));
        context.instances.pop();

        start();
        context.register_pal3a_camera_task(scene.clone(), false);
        context.instances.pop();
        context.tick_pal3a_camera_tasks(owner, Some(&scene), false, 0.5);
        assert!(camera.step_camera_tween(0.));

        let replacement_owner = context.push_test_proc(SceProcContext::new_from_id(sce, 1602));
        context.register_pal3a_camera_task(scene.clone(), true);
        let replacement = ComRc::from_object(encounter_owner_fixture(GameType::PAL3A).0);
        context.retain_pal3a_camera_scene(Some(&replacement));
        context.tick_pal3a_camera_tasks(replacement_owner, Some(&replacement), true, 0.5);
        assert!(!context.pal3a_camera_blocks_instance(replacement_owner));
        assert!(camera.step_camera_tween(0.));
    }

    #[test]
    fn pal3a_detached_emote_keeps_role_and_mark_order_without_waiting() {
        let mut inst = Vec::new();
        for opcode in [173i32, 72] {
            for value in [opcode, 9, 1] {
                inst.extend(value.to_le_bytes());
            }
        }
        let mut context = pal3_context(inst);
        for waiting in [false, true] {
            assert_eq!(
                context.decode_next_cmd(true).unwrap().debug(),
                format!("SceCommandRoleEmote {{ role: 1, id: 9, waiting: {waiting} }}")
            );
        }
        assert!(context.proc_completed());
    }

    #[test]
    fn shipped_pal3a_collapse_quake_reads_amplitude_first_and_blocks() {
        // M06/2 procedure 1309: 30 units of shake for two seconds.
        let mut inst = vec![118, 0, 0, 0];
        inst.extend(30_f32.to_le_bytes());
        inst.extend(2_f32.to_le_bytes());
        let mut context = pal3_context(inst);
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandCameraTween::new(CameraTweenTarget::Quake(30.), 2., 0)
                .with_pal3a_wait(Some(true))
                .debug()
        );
        assert!(context.proc_completed());
    }
}

impl SceProcContext {
    pub fn new_from_id(sce: Rc<SceFile>, proc_id: u32) -> Self {
        let index = sce
            .proc_headers
            .iter()
            .position(|h| h.id == proc_id)
            .unwrap();
        Self::new(sce, index)
    }

    pub fn new_from_name(sce: Rc<SceFile>, proc_name: &str) -> Option<Self> {
        sce.proc_headers
            .iter()
            .position(|h| h.name.to_lowercase() == proc_name.to_lowercase())
            .and_then(|index| Some(Self::new(sce, index)))
    }

    fn new(sce: Rc<SceFile>, index: usize) -> Self {
        let proc = &sce.proc_headers[index];
        let proc_id = proc.id;

        debug!(
            "Start executing SceProc {} Id {} Offset {}",
            proc.name, proc.id, proc.offset
        );
        // Native 433dc0 copies scalar payload bits, including float defaults.
        let local_vars = sce.procs[&proc_id]
            .local_vars
            .iter()
            .enumerate()
            .filter_map(|(index, local)| {
                if !matches!(local.unknown, 1 | 2 | 4) {
                    return None;
                }
                let value = if local.unknown_vec.is_empty() {
                    0
                } else {
                    i32::from_le_bytes(local.unknown_vec.get(..4)?.try_into().unwrap())
                };
                Some((index as i16, value))
            })
            .collect();
        Self {
            sce,
            proc_id,
            program_counter: 0,
            local_vars,
            dlgsel: 0,
            timesel: 0,
            fop_state: FopState::new(),
            run_mode: 1,
            pal3a_camera_tasks: Vec::new(),
        }
    }

    pub fn set_local(&mut self, var: i16, value: i32) {
        self.local_vars.insert(var, value);
    }

    pub fn get_local(&self, var: i16) -> Option<i32> {
        self.local_vars.get(&var).and_then(|v| Some(*v))
    }

    pub(super) fn get_typed_local(&self, var: i16, kind: u8) -> Option<i32> {
        let local = self.sce.procs[&self.proc_id].local_vars.get(var as usize)?;
        if local.unknown != kind {
            return None;
        }
        self.get_local(var)
    }

    pub(super) fn fop_state_mut(&mut self) -> &mut FopState {
        &mut self.fop_state
    }

    pub fn set_dlgsel(&mut self, value: i32) {
        self.dlgsel = value;
    }

    pub fn get_dlgsel(&self) -> i32 {
        self.dlgsel
    }

    pub fn set_timesel(&mut self, value: i32) {
        self.timesel = value;
    }

    pub fn get_timesel(&self) -> i32 {
        self.timesel
    }

    /// Numeric id of this procedure in the loaded `SceFile`. Used by
    /// the agent server to surface the currently-executing proc.
    pub fn proc_id(&self) -> u32 {
        self.proc_id
    }

    #[cfg(test)]
    fn get_next_cmd(&mut self) -> Option<Box<dyn SceCommand>> {
        self.decode_next_cmd(false)
    }

    fn decode_next_cmd(&mut self, pal3a: bool) -> Option<Box<dyn SceCommand>> {
        if self.proc_completed() {
            return None;
        }

        let cmd = data_read::i16(self);
        let access_local_var = data_read::i16(self);
        match cmd {
            1 => {
                // Idle
                command!(self, SceCommandIdle, length: f32)
            }
            2 if access_local_var & 1 != 0 => {
                let var = data_read::i16(self);
                Some(Box::new(SceCommandScriptRunMode::from_variable(var)))
            }
            2 => {
                // ScriptRunMode
                command!(self, SceCommandScriptRunMode, mode: i32)
            }
            3 => {
                // Goto
                command!(self, SceCommandGoto, offset: u32)
            }
            4 => Some(Box::new(SceCommandFop::clear())),
            5 => {
                // FOP
                command!(self, SceCommandFop, op: i32)
            }
            6..=11 => {
                let rhs = if access_local_var & 2 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                let lhs = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandNativeCmp::new(cmd, lhs, rhs)))
            }
            12 => {
                // TestGoto
                command!(self, SceCommandTestGoto, offset: u32)
            }
            13 | 14 if cmd == 13 || !pal3a => {
                let source = if access_local_var & 2 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                if access_local_var & 1 != 0 {
                    let var = data_read::i16(self);
                    if cmd == 14 {
                        Some(Box::new(SceCommandAdd::new(var, source)))
                    } else {
                        Some(Box::new(match source {
                            ScalarOperand::Variable(source) => {
                                SceCommandLet::from_variable(var, source)
                            }
                            ScalarOperand::Literal(value) => SceCommandLet::new(var, value),
                        }))
                    }
                } else {
                    // A literal destination writes only the native argument temporary.
                    let _ = data_read::i32(self);
                    Some(Box::new(SceCommandNop::new()))
                }
            }
            16 => {
                //Call
                command!(self, SceCommandCall, proc_id: u32)
            }
            17 => {
                // Rnd
                command!(self, SceCommandRnd, var: i16, value: i32)
            }
            18 => Some(Box::new(SceCommandFop::negate())),
            19 => {
                // Between
                command!(self, SceCommandBetween, var: i16, lb: i32, rh: i32)
            }
            20 => {
                // RolePathTo
                command!(
                    self,
                    SceCommandRolePathTo,
                    role_id: i32,
                    x: i32,
                    y: i32,
                    unknown: i32
                )
            }
            21 => {
                // RoleSetPos
                command!(self, SceCommandRoleSetPos, role_id: i32, x: i32, y: i32)
            }
            22 => {
                // RoleShowAction
                command!(
                    self,
                    SceCommandRoleShowAction,
                    role_id: i32,
                    action_name: string,
                    repeat_mode: i32,
                )
            }
            23 => {
                // RoleSetFace
                command!(self, SceCommandRoleSetFace, role_id: i32, direction: i32)
            }
            24 => {
                // RoleTurnFace
                command!(self, SceCommandRoleTurnFace, role_id: i32, degree: i32)
            }
            25 => {
                // TeamOpen
                Some(Box::new(SceCommandTeam::new(true)))
            }
            26 => {
                // TeamClose
                Some(Box::new(SceCommandTeam::new(false)))
            }
            27 => {
                // RoleInput
                command!(self, SceCommandRoleInput, enable_input: i32)
            }
            28 => {
                // RoleActive
                command!(self, SceCommandRoleActive, role: i32, active: i32)
            }
            29 => {
                // RoleScript
                command!(self, SceCommandRoleScript, role: i32, proc_id: i32)
            }
            30 => {
                // CameraFocusRole
                Some(Box::new(SceCommandCameraControl::FocusRole(
                    data_read::i32(self),
                )))
            }
            31 => {
                // CameraFocusPoint
                let z = data_read::f32(self);
                let y = data_read::f32(self);
                let x = data_read::f32(self);
                Some(Box::new(SceCommandCameraControl::FocusPoint(Vec3::new(
                    x, y, z,
                ))))
            }
            32..=35 => {
                let wait = pal3a.then(|| data_read::i32(self) > 0);
                let easing = data_read::i32(self);
                let duration = data_read::f32(self);
                let target = match cmd {
                    32 => CameraTweenTarget::Distance(data_read::f32(self)),
                    33 | 35 => {
                        let pitch = data_read::f32(self).to_radians();
                        let yaw = data_read::f32(self).to_radians();
                        if cmd == 33 {
                            CameraTweenTarget::Orbit { yaw, pitch }
                        } else {
                            CameraTweenTarget::Wag { yaw, pitch }
                        }
                    }
                    _ => {
                        let z = data_read::f32(self);
                        let y = data_read::f32(self);
                        let x = data_read::f32(self);
                        CameraTweenTarget::Eye(Vec3::new(x, y, z))
                    }
                };
                Some(Box::new(
                    SceCommandCameraTween::new(target, duration, easing).with_pal3a_wait(wait),
                ))
            }
            36 => {
                // CameraSet
                command!(
                    self,
                    SceCommandCameraSet,
                    y_rot: f32,
                    x_rot: f32,
                    distance: f32,
                    x: f32,
                    y: f32,
                    z: f32,
                )
            }
            37 => {
                // CameraDefault
                command!(self, SceCommandCameraDefault, preset: i32)
            }
            38 => {
                // CameraPushState
                Some(Box::new(SceCommandCameraControl::Push))
            }
            39 => {
                // CameraPopState
                Some(Box::new(SceCommandCameraControl::Pop))
            }
            41 if !pal3a => {
                let [value, attribute, role] = [4, 2, 1].map(|mask| {
                    if access_local_var & mask != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                });
                Some(Box::new(SceCommandSetRoleResource::new(
                    role, attribute, value,
                )))
            }
            42 => {
                // LK_Ghost
                command!(self, SceCommandLkGhost, ghost: i32)
            }
            43 => {
                // FavorAdd
                command!(self, SceCommandFavorAdd, role_id: i32, amount: i32)
            }
            46 => {
                // AddItem
                command!(self, SceCommandAddItem, item_id: i32, count: i32)
            }
            47 => {
                // RemoveItem
                command!(self, SceCommandRemoveItem, item_id: i32)
            }
            48 => {
                // AddMoney
                command!(self, SceCommandAddMoney, amount: i32)
            }
            49 => {
                // GetMoney
                command!(self, SceCommandGetMoney, var: i16)
            }
            50 => {
                // GetFavor
                let (variable, role) = if access_local_var == 0 {
                    (data_read::i32(self) as i16, data_read::i32(self))
                } else {
                    (data_read::i16(self), data_read::i32(self))
                };
                let role = if access_local_var & 2 != 0 || !(0..=5).contains(&role) {
                    ScalarOperand::Variable(role as i16)
                } else {
                    ScalarOperand::Literal(role)
                };
                Some(Box::new(SceCommandGetFavor::new(variable, role)))
            }
            51 => {
                // AddSkill
                command!(self, SceCommandAddSkill, role_id: i32, skill_id: i32)
            }
            52 => {
                // GetFavorite
                let variable = if access_local_var == 0 {
                    data_read::i32(self) as i16
                } else {
                    data_read::i16(self)
                };
                Some(Box::new(SceCommandGetFavorite::new(variable)))
            }
            53 if !pal3a => {
                if access_local_var & 1 != 0 {
                    Some(Box::new(SceCommandGetLeastFavorite::new(data_read::i16(
                        self,
                    ))))
                } else {
                    // A literal destination only changes the native argument temporary.
                    let _ = data_read::i32(self);
                    Some(Box::new(SceCommandNop::new()))
                }
            }
            54 => {
                // FullRoleAtt
                command!(self, SceCommandFullRoleAtt, role_id: i32, attribute: i32)
            }
            62 => {
                // Dlg
                command!(self, SceCommandDlg, text: string)
            }
            63 => {
                // LoadScene
                command!(self, SceCommandLoadScene, name: string, sub_name: string)
            }
            65 => {
                // DlgSel
                command!(self, SceCommandDlgSel, list: list)
            }
            66 => {
                // GetDlgSel
                command!(self, SceCommandGetDlgSel, var: i16)
            }
            67 => {
                // DlgFace
                command!(self, SceCommandDlgFace, id: i32, face_name: string, left_or_right: i32)
            }
            68 => {
                command!(self, SceCommandNote, text: string)
            }
            69 => {
                // FadeOut
                command!(self, SceCommandFadeOut)
            }
            70 => {
                // FadeIn
                command!(self, SceCommandFadeIn)
            }
            71 => {
                // RoleStop
                command!(self, SceCommandRoleStop, role_id: i32)
            }
            72 | 173 if cmd == 72 || pal3a => {
                let id = data_read::i32(self);
                let role = data_read::i32(self);
                let waiting = cmd == 72;
                debug!("SceCommandRoleEmote {role} {id} wait={waiting}");
                Some(Box::new(SceCommandRoleEmote::new(role, id, waiting)))
            }
            74 => {
                let mut operand = |mask| {
                    if access_local_var & mask != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                };
                let direction = operand(2);
                let object = operand(1);
                Some(Box::new(SceCommandClimb::new(object, direction)))
            }
            76 => {
                // DlgTime
                command!(self, SceCommandDlgTime, text: string)
            }
            77 => {
                // GetTimeSel
                command!(self, SceCommandGetTimeSel, var: i16)
            }
            78 => {
                command!(self, SceCommandHaveItem, item_id: i32)
            }
            79 => {
                // PlaySound
                command!(self, SceCommandPlaySound, name: string, repeat: i32)
            }
            80 => {
                // CombatBoss
                command!(self, SceCommandCombatBoss, a: i32, b: i32, c: i32, d: i32, e: i32, f: i32)
            }
            81 => {
                // FadeOutWhite
                command!(self, SceCommandFadeOutWhite)
            }
            82 => {
                command!(self, SceCommandCombatSetting, rounds: i32)
            }
            83 => {
                // CombatMustFail
                Some(Box::new(SceCommandCombatSetting::must_fail()))
            }
            85 => {
                // ObjectActive
                command!(self, SceCommandObjectActive, object_id: i32, active: i32)
            }
            86 => {
                let wait = if pal3a {
                    data_read::i32(self) <= 0
                } else {
                    true
                };
                let rows = data_read::i32(self);
                let name = data_read::string(self);
                Some(Box::new(SceCommandCaption::new(name, rows, wait)))
            }
            87 => {
                command!(self, SceCommandOpenDoor, id: i32)
            }
            88 => {
                let operand = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandHyMode(operand)))
            }
            89 => {
                // HY_FLY
                command!(
                    self,
                    SceCommandHyFly,
                    position_x: f32,
                    position_y: f32,
                    position_z: f32
                )
            }
            90 => {
                command!(self, SceCommandObjectMove, id: i32, x: f32, y: f32, z: f32, duration: f32)
            }
            91 => {
                // FadeInWhite
                command!(self, SceCommandFadeInWhite)
            }
            100 => Some(Box::new(SceCommandAssistantEntry::deal(data_read::string(
                self,
            )))),
            101 if pal3a => {
                let _ = data_read::i32(self);
                Some(Box::new(SceCommandNop::new()))
            }
            101 => {
                if access_local_var & 1 != 0 {
                    Some(Box::new(SceCommandGetHockShopGrade(data_read::i16(self))))
                } else {
                    let _ = data_read::i32(self);
                    Some(Box::new(SceCommandNop::new()))
                }
            }
            102 => {
                let operand = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandSwitchRs(operand)))
            }
            104 if pal3a => Some(Box::new(SceCommandNop::new())),
            104 => {
                // APPR Entry (`0x437080`)
                command!(self, SceCommandApprEntry)
            }
            105 if !pal3a => Some(Box::new(SceCommandKillFlyer::new())),
            105 if pal3a => Some(Box::new(SceCommandNop::new())),
            103 if !pal3a => Some(Box::new(SceCommandAssistantEntry::new(
                7,
                data_read::i32(self),
            ))),
            103 if pal3a => {
                let _ = data_read::i32(self);
                Some(Box::new(SceCommandNop::new()))
            }
            106 if pal3a => {
                let _ = data_read::i32(self);
                Some(Box::new(SceCommandNop::new()))
            }
            106 => {
                // ENCAMP_Entry
                Some(Box::new(SceCommandEncampEntry::new(data_read::i32(self))))
            }
            107 if pal3a => {
                let _ = data_read::i32(self);
                Some(Box::new(SceCommandNop::new()))
            }
            107 => {
                // SKEE_Entry (`0x436f40`)
                command!(self, SceCommandSkeeEntry, after_proc_id: i32)
            }
            108 if pal3a => {
                let _ = data_read::i16(self);
                Some(Box::new(SceCommandNop::new()))
            }
            108 => {
                // Get Appr
                command!(self, SceCommandGetAppr, var: i16)
            }
            109 => {
                let operand = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandMenuFeature::sword(operand)))
            }
            110 => {
                let operand = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandMenuFeature::handbook(operand)))
            }
            111 if pal3a => {
                let _ = data_read::i32(self);
                Some(Box::new(SceCommandNop::new()))
            }
            111 => {
                // Specify_Compos
                Some(Box::new(SceCommandSpecifyCompos::new(data_read::i32(self))))
            }
            112 => {
                // Entry_HideAndSeek (native 0x437c20 -> 0x406ff0(0))
                command!(self, SceCommandEntryHideAndSeek)
            }
            113 => {
                // Start_HideFight
                command!(self, SceCommandStartHideFight)
            }
            115 => {
                // Movie
                command!(self, SceCommandMovie, name: string)
            }
            116 => {
                // SetRoleTexture
                command!(self, SceCommandSetRoleTexture, role: i32, texture: string)
            }
            117 if pal3a => {
                let easing = data_read::i32(self);
                let duration = data_read::i32(self);
                let z = data_read::i32(self);
                let y = data_read::i32(self);
                let x = data_read::i32(self);
                Some(Box::new(SceCommandWorldRotation::rotate(
                    Vec3::new(x as f32, y as f32, z as f32),
                    duration as f32,
                    easing,
                )))
            }
            117 => {
                let z = data_read::i32(self);
                let y = data_read::i32(self);
                let x = data_read::i32(self);
                Some(Box::new(SceCommandWorldRotation::rotate(
                    Vec3::new(x as f32, y as f32, z as f32),
                    5.,
                    0,
                )))
            }
            118 => {
                let amplitude = data_read::f32(self);
                let duration = data_read::f32(self);
                Some(Box::new(
                    SceCommandCameraTween::new(CameraTweenTarget::Quake(amplitude), duration, 0)
                        .with_pal3a_wait(pal3a.then_some(true)),
                ))
            }
            119 => {
                // ShowChatRest
                command!(
                    self,
                    SceCommandShowChatRest,
                    config_file: string,
                    enough_money_proc: u32,
                    not_enough_money_proc: u32,
                    after_rest_proc: u32
                )
            }
            120..=123 if !pal3a => {
                if access_local_var & 1 != 0 {
                    let setting = match cmd {
                        120 => HockShopSetting::Strategy,
                        121 => HockShopSetting::Period,
                        122 => HockShopSetting::Interest,
                        _ => HockShopSetting::Redemption,
                    };
                    Some(Box::new(SceCommandGetHockShopSetting(
                        setting,
                        data_read::i16(self),
                    )))
                } else {
                    let _ = data_read::i32(self);
                    Some(Box::new(SceCommandNop::new()))
                }
            }
            124 => {
                // Trigger
                command!(self, SceCommandTrigger, id: i32)
            }
            125 => {
                let option = if access_local_var & 2 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                let id = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandSetBigMapElement::from_operands(
                    id, option,
                )))
            }
            126 => {
                // GetSwitch
                command!(self, SceCommandGetSwitch, sub_scene: string, id: i32, var: i16)
            }
            127 if pal3a => {
                let _ = data_read::i32(self);
                let _ = data_read::i32(self);
                Some(Box::new(SceCommandNop::new()))
            }
            127 => {
                command!(self, SceCommandEntryRow, id: i32, proc_id: i32)
            }
            128 => {
                let z = data_read::i32(self);
                let y = data_read::i32(self);
                let x = data_read::i32(self);
                Some(Box::new(SceCommandWorldRotation::inverse(Vec3::new(
                    x as f32, y as f32, z as f32,
                ))))
            }
            129 if pal3a => {
                let _ = data_read::i32(self);
                Some(Box::new(SceCommandNop::new()))
            }
            129 => {
                // SKEE_Entry alias (`0x436f40` registered at both 107 and 129)
                command!(self, SceCommandSkeeEntry, after_proc_id: i32)
            }
            130 => {
                let rhs = if access_local_var & 2 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                let lhs = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandDist::new(lhs, rhs)))
            }
            131 => Some(Box::new(SceCommandCombatSetting::not_game_over())),
            132 => {
                let destination = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandGetCombat::from_operand(destination)))
            }
            133 => {
                // Music
                command!(self, SceCommandMusic, name: string, unknown: i32)
            }
            134 => {
                // StopMusic
                command!(self, SceCommandStopMusic)
            }
            135 => {
                let role = data_read::i32(self);
                Some(Box::new(SceCommandRoleFade::new(role, false)))
            }
            136 => {
                let role = data_read::i32(self);
                Some(Box::new(SceCommandRoleFade::new(role, true)))
            }
            137 => {
                // IfInTeam
                command!(self, SceCommandIfInTeam, role_id: i32)
            }
            138 => {
                let operand = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandSwordSkill(operand)))
            }
            139 => {
                command!(self, SceCommandPal3Fog, plane_offset: f32, red: u32, green: u32, blue: u32)
            }
            140 => {
                let operand = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandWeather::snow(operand)))
            }
            141 => {
                let operand = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandScreenEffect(operand)))
            }
            142 => {
                // CEft_Pos
                let x = data_read::f32(self);
                let y = data_read::f32(self);
                let z = data_read::f32(self);
                Some(Box::new(SceCommandSceneEffect::position(x, y, z)))
            }
            143 => {
                // CEft
                Some(Box::new(SceCommandSceneEffect::spawn(data_read::i32(self))))
            }
            144 => {
                // CEft_Role
                Some(Box::new(SceCommandSceneEffect::role(data_read::i32(self))))
            }
            146 if !pal3a => Some(Box::new(SceCommandAssistantEntry::new(
                3,
                data_read::i32(self),
            ))),
            146 if pal3a => {
                let _ = data_read::i32(self);
                Some(Box::new(SceCommandNop::new()))
            }
            145 => {
                // AverageLv
                if pal3a {
                    // PAL3A 0x440c3a consumes only the role; the native offset is zero.
                    Some(Box::new(SceCommandAverageLv::new_pal3a(data_read::i32(
                        self,
                    ))))
                } else {
                    command!(self, SceCommandAverageLv, role_id: i32, offset: i32)
                }
            }
            147 => Some(Box::new(SceCommandSwitch2Menu)),
            148 => {
                // CEft_Load
                Some(Box::new(SceCommandSceneEffect::load(data_read::i32(self))))
            }
            149 => {
                // GiveCloth
                if access_local_var & 1 != 0 {
                    Some(Box::new(SceCommandGiveCloth::new(data_read::i16(self))))
                } else {
                    Some(Box::new(SceCommandGiveCloth::literal(data_read::i32(self))))
                }
            }
            150 => {
                command!(self, SceCommandLoadAct, role: i32, action: string)
            }
            151 => {
                let operand = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandWeather::rain(operand)))
            }
            152 => {
                let operand = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandWaterMagic(operand)))
            }
            153 => {
                // FullTeamAtt
                command!(self, SceCommandFullTeamAtt)
            }
            154 => {
                command!(self, SceCommandGuideBee, layer: i32, x: i32, z: i32)
            }
            155 => {
                // CameraYaw
                Some(Box::new(SceCommandCameraControl::Yaw(data_read::f32(self))))
            }
            156 => Some(Box::new(SceCommandXjPic)),
            157 if !pal3a && access_local_var == 0 => {
                command!(self, SceCommandFieldNotice, text: string)
            }
            158 => {
                let id = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandObjNotLoad::new(id)))
            }
            159 => Some(Box::new(SceCommandInitFlower)),
            160 if pal3a => Some(Box::new(SceCommandGhostHuntEntry::default())),
            162 => {
                let alpha = data_read::f32(self);
                let blue = data_read::f32(self);
                let green = data_read::f32(self);
                let red = data_read::f32(self);
                let strength = data_read::f32(self);
                let end = data_read::f32(self);
                let start = data_read::f32(self);
                Some(Box::new(SceCommandPal3Fog::depth(
                    start, end, strength, red, green, blue, alpha,
                )))
            }
            163 if pal3a => {
                let destination = if access_local_var & 4 != 0 {
                    Some(data_read::i16(self))
                } else {
                    let _ = data_read::i32(self);
                    None
                };
                let object = if access_local_var & 2 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                if access_local_var & 1 != 0 {
                    let _ = data_read::i16(self);
                    log::warn!("SCE 163: string variable operands are not supported");
                    return Some(Box::new(SceCommandNop::new()));
                }
                let len = usize::from(data_read::u16(self));
                let sub_scene = if len == 0 {
                    String::new()
                } else {
                    self.read_string(len)
                };
                match destination {
                    Some(destination) if !sub_scene.is_empty() => {
                        Some(Box::new(SceCommandGetSavedObjectStatus {
                            destination,
                            object,
                            sub_scene,
                        }))
                    }
                    _ => Some(Box::new(SceCommandNop::new())),
                }
            }
            164 if pal3a => {
                let mut scalar = |flag| {
                    if access_local_var & flag != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                };
                Some(Box::new(SceCommandPaperSpirit {
                    mode: scalar(2),
                    slot: scalar(1),
                }))
            }
            166 if pal3a => {
                let mut scalar = |flag| {
                    if access_local_var & flag != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                };
                Some(Box::new(SceCommandRoleWeaponAction::new(
                    scalar(2),
                    scalar(1),
                )))
            }
            167 if pal3a => {
                let args = std::array::from_fn(|i| {
                    if access_local_var & (0x80 >> i) != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                });
                if access_local_var & 1 != 0 {
                    let _ = data_read::i16(self);
                    log::warn!("SCE 167: string variable operands are not supported");
                    return Some(Box::new(SceCommandNop::new()));
                }
                let len = data_read::u16(self) as usize;
                if len == 0 {
                    log::warn!("SCE 167: missing sky effect name");
                    return Some(Box::new(SceCommandNop::new()));
                }
                let name = self.read_string(len);
                Some(Box::new(SceCommandSkyEffect { args, name }))
            }
            169 | 170 if pal3a => Some(Box::new(SceCommandPal3aTask {
                id: data_read::string(self),
                finish: cmd == 170,
            })),
            // PAL3A camera task modes 7 and 8 use the same tick handler.
            174 | 175 if pal3a => Some(Box::new(SceCommandCameraWagAndZoom(std::array::from_fn(
                |index| {
                    if access_local_var & (0x20 >> index) != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                },
            )))),
            178 if pal3a => {
                let mut scalar = |flag| {
                    if access_local_var & flag != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                };
                Some(Box::new(SceCommandRoleSetHeight {
                    height: scalar(2),
                    role: scalar(1),
                }))
            }
            176 | 177 if pal3a => {
                let value = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandBattleRequestFlag {
                    second: cmd == 177,
                    value,
                }))
            }
            179 if pal3a => {
                let clip = if access_local_var & 8 != 0 {
                    let _ = data_read::i16(self);
                    None
                } else {
                    let len = data_read::u16(self) as usize;
                    Some(if len == 0 {
                        String::new()
                    } else {
                        self.read_string(len)
                    })
                };
                let args = [4, 2, 1].map(|flag| {
                    if access_local_var & flag != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                });
                if let Some(clip) = clip {
                    Some(Box::new(SceCommandRolePathWithClip::new(clip, args)))
                } else {
                    log::warn!("SCE 179: string variable operands are not supported");
                    Some(Box::new(SceCommandNop::new()))
                }
            }
            181 if pal3a => Some(Box::new(SceCommandCameraDirection([8, 4, 2, 1].map(
                |flag| {
                    if access_local_var & flag != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                },
            )))),
            182 if pal3a => {
                let destination = if access_local_var & 1 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                Some(Box::new(SceCommandGetNimbusCasts(destination)))
            }
            183 if pal3a => {
                let rows = if access_local_var & 2 != 0 {
                    ScalarOperand::Variable(data_read::i16(self))
                } else {
                    ScalarOperand::Literal(data_read::i32(self))
                };
                if access_local_var & 1 != 0 {
                    let _ = data_read::i16(self);
                    log::warn!("SCE 183: string variable operands are not supported");
                    Some(Box::new(SceCommandNop::new()))
                } else {
                    let len = data_read::u16(self) as usize;
                    let name = if len == 0 {
                        String::new()
                    } else {
                        self.read_string(len)
                    };
                    Some(Box::new(SceCommandCaptionContinuation::new(name, rows)))
                }
            }
            184..=187 if pal3a => {
                let mut scalar = |flag| {
                    if access_local_var & flag != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                };
                match cmd {
                    184 => Some(Box::new(SceCommandNpcOpacity {
                        opacity: scalar(2),
                        role: scalar(1),
                    })),
                    185 => {
                        let right = scalar(2);
                        let left = scalar(1);
                        Some(Box::new(SceCommandPortraitChoice::new(left, right)))
                    }
                    186 => Some(Box::new(SceCommandGetPortraitChoice(scalar(1)))),
                    187 => Some(Box::new(SceCommandResetAnimatedDoor(scalar(1)))),
                    _ => unreachable!(),
                }
            }
            188 if pal3a => {
                let input_enabled = data_read::i32(self) == 1;
                let z = data_read::f32(self);
                let y = data_read::f32(self);
                let x = data_read::f32(self);
                Some(Box::new(SceCommandCameraControl::Pal3aFocus {
                    point: Some(Vec3::new(x, y, z)),
                    input_enabled,
                }))
            }
            189 if pal3a => Some(Box::new(SceCommandCameraControl::Pal3aFocus {
                point: None,
                input_enabled: data_read::i32(self) == 1,
            })),
            192 if pal3a => Some(Box::new(SceCommandCombatStartWolfForm)),
            193 if pal3a => {
                let [enabled, role] = [2, 1].map(|flag| {
                    if access_local_var & flag != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                });
                Some(Box::new(SceCommandInTeamSilent::new(role, enabled)))
            }
            194 if pal3a => Some(Box::new(SceCommandCompletionSave)),
            195 if pal3a => {
                let music = if access_local_var & 64 != 0 {
                    let _ = data_read::i16(self);
                    None
                } else {
                    let len = usize::from(data_read::u16(self));
                    Some(if len == 0 {
                        String::new()
                    } else {
                        self.read_string(len)
                    })
                };
                let mut enemies = [32, 16, 8, 4, 2, 1].map(|flag| {
                    if access_local_var & flag != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                });
                enemies.reverse();
                if let Some(music) = music {
                    Some(Box::new(SceCommandCombatBoss::with_music(enemies, music)))
                } else {
                    log::warn!("SCE 195: string variable operands are not supported");
                    Some(Box::new(SceCommandNop::new()))
                }
            }
            196 if pal3a => Some(Box::new(SceCommandCombatStartPeachBeastForm)),
            197 if pal3a => {
                let [value, role] = [2, 1].map(|flag| {
                    if access_local_var & flag != 0 {
                        ScalarOperand::Variable(data_read::i16(self))
                    } else {
                        ScalarOperand::Literal(data_read::i32(self))
                    }
                });
                Some(Box::new(SceCommandRoleInteractionFacing(value, role)))
            }
            198 if pal3a => Some(Box::new(SceCommandCameraControl::ClearHorizontalDirection)),
            199 if pal3a => Some(Box::new(SceCommandProtagonistSmoke(true))),
            200 if pal3a => Some(Box::new(SceCommandProtagonistSmoke(false))),
            201 => {
                // RolePathOut
                command!(
                    self,
                    SceCommandRolePathOut,
                    role_id: i32,
                    x: i32,
                    y: i32,
                    unknown: i32
                )
            }
            202 => {
                // InTeam
                command!(self, SceCommandInTeam, role_id: i32, enabled: i32)
            }
            203 => {
                // RoleSetLayer
                command!(self, SceCommandRoleSetLayer, role_id: i32, layer: i32)
            }
            204 => {
                // RoleCtrl
                command!(self, SceCommandRoleCtrl, role_id: i32)
            }
            205 => {
                // RoleOverlap
                command!(self, SceCommandRoleOverlap, role_id: i32, value: i32)
            }
            206 => {
                // RoleScale
                command!(self, SceCommandRoleScale, role_id: i32, scale: f32)
            }
            207 => {
                // RoleActAutoStand
                command!(
                    self,
                    SceCommandRoleActAutoStand,
                    role_id: i32,
                    auto_play_idle: i32
                )
            }
            208 => {
                // RoleMoveBack
                command!(self, SceCommandRoleMoveBack, role_id: i32, speed: f32)
            }
            209 => {
                // RoleFaceRole
                command!(self, SceCommandRoleFaceRole, role_id: i32, role_id2: i32)
            }
            210 => {
                // RoleTurnFaceA
                command!(self, SceCommandRoleSetFace, role_id: i32, direction: i32)
            }
            211 => {
                // TeamOpenA
                Some(Box::new(SceCommandTeam::new_advanced(true)))
            }
            212 => {
                // TeamCloseA
                Some(Box::new(SceCommandTeam::new_advanced(false)))
            }
            214 => {
                // RoleMovTo
                command!(
                    self,
                    SceCommandRoleMoveTo,
                    role_id: i32,
                    x: i32,
                    y: i32,
                    unknown: i32
                )
            }
            216 if pal3a => Some(Box::new(SceCommandArmM19Carryover)),
            221 => {
                // RoleEndAction
                command!(self, SceCommandRoleEndAction, role_id: i32)
            }
            250 => {
                // CameraFree
                command!(self, SceCommandCameraControl, follow: i32)
            }
            251 => {
                // CameraFocusObject
                Some(Box::new(SceCommandCameraControl::FocusObject(
                    data_read::i32(self),
                )))
            }
            360 => {
                let duration = data_read::f32(self);
                let z = data_read::f32(self);
                let y = data_read::f32(self);
                let x = data_read::f32(self);
                let distance = data_read::f32(self);
                let pitch = data_read::f32(self).to_radians();
                let yaw = data_read::f32(self).to_radians();
                let target = CameraTweenTarget::Reframe {
                    eye: Vec3::new(x, y, z),
                    yaw,
                    pitch,
                    distance,
                };
                Some(Box::new(
                    SceCommandCameraTween::new(target, duration, 1)
                        .with_pal3a_wait(pal3a.then_some(true)),
                ))
            }
            default => {
                error!("Unsupported command: {}", default);
                self.put(4);
                panic!();
            }
        }
    }

    fn jump_to(&mut self, addr: u32) {
        self.program_counter = addr as usize;
    }

    fn put(&mut self, count: usize) {
        self.program_counter -= count;
    }

    fn read_string(&mut self, len: usize) -> String {
        let proc = self.sce.procs.get(&self.proc_id).unwrap();
        let end = self.program_counter + len;
        let (cow, had_errors) =
            encoding_rs::GBK.decode_without_bom_handling(&proc.inst[self.program_counter..end - 1]);
        let text = if had_errors {
            cow.replace('\u{FFFD}', "")
        } else {
            cow.into_owned()
        };
        self.program_counter = end;
        text
    }

    fn read(&mut self, count: usize) -> &[u8] {
        let proc = self.sce.procs.get(&self.proc_id).unwrap();
        let ret = &proc.inst[self.program_counter..self.program_counter + count];
        self.program_counter += count;
        ret
    }

    fn proc_completed(&self) -> bool {
        let proc = self.sce.procs.get(&self.proc_id).unwrap();
        self.program_counter >= proc.inst.len()
    }
}

#[cfg(test)]
mod assignment_tests {
    use super::*;
    use crate::openpal3::loaders::sce_loader::{SceProc, SceProcHeader};

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; shipped Q01 bamboo cutscene"]
    fn shipped_pal3_bamboo_dialogue_orders_kneeling_and_scene_sword() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/Q01/Q01.sce"));
        let mut context = SceProcContext::new_from_id(sce, 1009);
        context.program_counter = 0x039b; // Movie 1K, after the earlier sword actor is hidden.
        let kneel = SceCommandRoleShowAction::new(-1, "z17".into(), -1).debug();
        let scene_sword = SceCommandRoleActive::new(14, 1).debug();
        let mut seen = Vec::new();
        while context.program_counter <= 0x0564 {
            let offset = context.program_counter;
            let command = context.decode_next_cmd(false).unwrap().debug();
            if command == kneel || command == scene_sword || command.starts_with("SceCommandDlg ") {
                seen.push((offset, command));
            }
        }
        assert_eq!(
            seen.iter().map(|(offset, _)| *offset).collect::<Vec<_>>(),
            [0x047e, 0x04a9, 0x04ce, 0x0523, 0x0564]
        );
        assert!(seen[0].1.contains("找死啊"));
        assert_eq!(seen[1].1, kneel);
        assert!(seen[2].1.contains("怎么……这剑……"));
        assert_eq!(seen[3].1, scene_sword);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; shipped Q01 bamboo cutscene"]
    fn shipped_pal3_bamboo_closes_the_team_after_xuejian_joins() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/Q01/Q01.sce"));
        let mut context = SceProcContext::new_from_id(sce, 1009);
        context.program_counter = 0x291f;
        let mut next = || context.decode_next_cmd(false).unwrap().debug();
        assert_eq!(next(), SceCommandInTeam::new(1, 1).debug());
        assert!(next().starts_with("SceCommandAverageLv"));
        assert_eq!(next(), SceCommandTeam::new(false).debug());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_q11_enables_sword_skill() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/Q11/Q11.sce"));
        let mut ctx = SceProcContext::new_from_id(sce, 1001);
        while ctx.program_counter < 3482 {
            assert!(ctx.decode_next_cmd(false).is_some());
        }
        assert_eq!(ctx.program_counter, 3482);
        let command = ctx.decode_next_cmd(false).unwrap();
        assert_eq!(command.debug(), "SceCommandSwordSkill(Literal(1))");
        assert!(!command.blocks_script());
        assert_eq!(ctx.program_counter, 3490);
        assert!(ctx.decode_next_cmd(false).is_some());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_tents_dispatch_the_blocking_encampment_command() {
        use crate::openpal3::loaders::{
            sce_loader::sce_load_from_file, scn_loader::scn_load_from_file,
        };

        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        for (scene, proc, flag, tent, blocks) in [
            ("M06", 119, 0, "wz07.pol", &[("1", 8)][..]),
            (
                "Q08",
                185,
                1,
                "wz08.pol",
                &[("Q08", 22), ("Q08F", 19), ("Q08P", 25)],
            ),
            ("M15", 122, 2, "wz09.pol", &[("2", 30)]),
            ("Q14", 107, 3, "wz10.pol", &[("Q14", 20)]),
        ] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                format!("/scene/{scene}/{scene}.sce"),
            ));
            let mut context = SceProcContext::new_from_id(sce, proc);
            assert_eq!(
                context.decode_next_cmd(false).unwrap().debug(),
                SceCommandScriptRunMode::new(2).debug()
            );
            assert_eq!(context.program_counter, 8);
            let entry = context.decode_next_cmd(false).unwrap();
            assert_eq!(entry.debug(), SceCommandEncampEntry::new(flag).debug());
            assert!(entry.blocks_script());
            assert_eq!(context.program_counter, 16);
            assert_eq!(
                context.decode_next_cmd(false).unwrap().debug(),
                SceCommandScriptRunMode::new(1).debug()
            );
            assert!(context.proc_completed());

            for &(block, object) in blocks {
                let scn = scn_load_from_file(
                    &vfs,
                    format!("/scene/{scene}/{block}.scn"),
                    crate::GameType::PAL3,
                );
                let node = scn
                    .nodes
                    .iter()
                    .find(|node| node.index == object)
                    .unwrap_or_else(|| panic!("Missing tent {object} in {scene}/{block}"));
                assert_eq!(node.name.to_ascii_lowercase(), tent);
                assert_eq!((node.node_type, node.sce_proc_id), (16, proc));
                assert_ne!(node.active, 0);
                assert_eq!(node.remaining_triggers, u8::MAX);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_composition_lessons_decode_at_instruction_boundaries() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        for (scene, proc, offset, product) in [
            ("Q01", 1808, 2863, 6204),
            ("Q03", 441, 3183, 6223),
            ("Q05", 1302, 2280, 6230),
            ("Q06", 1208, 1784, 6202),
            ("Q08", 117, 2879, 6224),
            ("Q10", 1301, 960, 6208),
            ("Q12", 107, 2593, 6210),
            ("Q14", 1301, 1496, 6206),
        ] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                format!("/scene/{scene}/{scene}.sce"),
            ));
            let mut context = SceProcContext::new_from_id(sce, proc);
            while context.program_counter < offset {
                assert!(context.decode_next_cmd(false).is_some(), "{scene}/{proc}");
            }
            assert_eq!(context.program_counter, offset, "{scene}/{proc}");
            let command = context.decode_next_cmd(false).unwrap();
            assert_eq!(
                command.debug(),
                SceCommandSpecifyCompos::new(product).debug()
            );
            assert!(command.blocks_script());
            assert_eq!(context.program_counter, offset + 8);
            assert!(context.decode_next_cmd(false).is_some());
        }
    }

    #[test]
    fn show_chat_rest_decodes_native_reversed_procedures_and_config_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![119, 0, 0, 0];
            for value in [12i32, 11, 10] {
                inst.extend_from_slice(&value.to_le_bytes());
            }
            inst.extend_from_slice(&9u16.to_le_bytes());
            inst.extend_from_slice(b"rest.txt\0");
            inst.extend_from_slice(&156u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "rest".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "rest".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            let command = context.decode_next_cmd(pal3a).unwrap();
            assert_eq!(
                command.debug(),
                "SceCommandShowChatRest { config_file: \"rest.txt\", enough_money_proc: 10, not_enough_money_proc: 11, after_rest_proc: 12 }"
            );
            assert!(!command.blocks_script());
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandXjPic"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn pal3a_native_stubs_consume_operands_without_blocking_or_loading() {
        let mut inst = vec![];
        for (opcode, operands) in [
            (101, vec![1i32]),
            (103, vec![23]),
            (104, vec![]),
            (105, vec![]),
            (106, vec![7]),
            (107, vec![9]),
            (108, vec![]),
            (111, vec![-1]),
            (127, vec![99, 1234]),
            (129, vec![8]),
            (146, vec![31]),
        ] {
            inst.extend_from_slice(&(opcode as u16).to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            for operand in operands {
                inst.extend_from_slice(&operand.to_le_bytes());
            }
            if opcode == 108 {
                inst.extend_from_slice(&(-1i16).to_le_bytes());
            }
        }
        inst.extend_from_slice(&156u16.to_le_bytes());
        inst.extend_from_slice(&0u16.to_le_bytes());
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1,
                offset: 0,
                name: "stubs".into(),
            }],
            procs: HashMap::from([(
                1,
                SceProc {
                    id: 1,
                    name: "stubs".into(),
                    local_vars: vec![],
                    inst,
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 1);
        for _ in 0..11 {
            let command = context.decode_next_cmd(true).unwrap();
            assert_eq!(command.debug(), "SceCommandNop");
            assert!(!command.blocks_script());
            assert!(!command.loads_scene());
        }
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            "SceCommandXjPic"
        );
        assert!(context.proc_completed());
    }

    #[test]
    fn get_combat_decodes_variable_and_literal_destinations_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![];
            for (flag, operand) in [(1, -1i32), (0, 99), (1, 0)] {
                inst.extend_from_slice(&132u16.to_le_bytes());
                inst.extend_from_slice(&(flag as u16).to_le_bytes());
                if flag == 0 {
                    inst.extend_from_slice(&operand.to_le_bytes());
                } else {
                    inst.extend_from_slice(&(operand as i16).to_le_bytes());
                }
            }
            inst.extend_from_slice(&156u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "combat".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "combat".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for expected in [
                "SceCommandGetCombat { destination: Variable(-1) }",
                "SceCommandGetCombat { destination: Literal(99) }",
                "SceCommandGetCombat { destination: Variable(0) }",
            ] {
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(command.debug(), expected);
                assert!(!command.blocks_script());
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandXjPic"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn native_defaults_apply_without_opt_in_for_both_titles() {
        for pal3a in [false, true] {
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "native".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "native".into(),
                        local_vars: vec![crate::openpal3::loaders::sce_loader::SceLocalVar {
                            unknown: 1,
                            unknown_vec: 17i32.to_le_bytes().to_vec(),
                        }],
                        inst: vec![2, 0, 1, 0, 0, 0],
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            assert_eq!(context.get_local(0), Some(17));
            assert_eq!(context.fop_state_mut().value(), Some(false));
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandScriptRunMode { mode: Variable(0) }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn assistant_entry_opcodes_preserve_native_operands_and_wait() {
        let mut inst = vec![];
        for (opcode, operand) in [(103u16, 23i32), (146, 31)] {
            inst.extend_from_slice(&opcode.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            inst.extend_from_slice(&operand.to_le_bytes());
        }
        inst.splice(0..0, [100, 0, 0, 0, 6, 0, b'd', b'e', b'a', b'l', b'!', 0]);
        inst.extend_from_slice(&156u16.to_le_bytes());
        inst.extend_from_slice(&0u16.to_le_bytes());
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1,
                offset: 0,
                name: "assistant".into(),
            }],
            procs: HashMap::from([(
                1,
                SceProc {
                    id: 1,
                    name: "assistant".into(),
                    local_vars: vec![],
                    inst,
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce.clone(), 1);
        for expected in [
            "SceCommandAssistantEntry { mode: 2, operand: 0, path: Some(\"deal!\"), requested: false }",
            "SceCommandAssistantEntry { mode: 7, operand: 23, path: None, requested: false }",
            "SceCommandAssistantEntry { mode: 3, operand: 31, path: None, requested: false }",
        ] {
            let command = context.decode_next_cmd(false).unwrap();
            assert_eq!(command.debug(), expected);
            assert!(command.blocks_script());
        }
        assert_eq!(
            context.decode_next_cmd(false).unwrap().debug(),
            "SceCommandXjPic"
        );
        assert!(context.proc_completed());
        let mut pal3a = SceProcContext::new_from_id(sce, 1);
        let command = pal3a.decode_next_cmd(true).unwrap();
        assert_eq!(
            command.debug(),
            "SceCommandAssistantEntry { mode: 2, operand: 0, path: Some(\"deal!\"), requested: false }"
        );
        assert!(command.blocks_script());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_smelting_entry_waits_and_names_an_existing_chat_proc() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/q13/Q13.sce"));
        assert!(sce.procs.contains_key(&1410));
        let mut context = SceProcContext::new_from_id(sce, 1409);
        let command = context.decode_next_cmd(false).unwrap();
        assert_eq!(
            command.debug(),
            "SceCommandAssistantEntry { mode: 3, operand: 1410, path: None, requested: false }"
        );
        assert!(command.blocks_script());
    }

    #[test]
    fn kill_flyer_opcode_105_waits_for_pal3() {
        let mut inst = vec![];
        inst.extend_from_slice(&105u16.to_le_bytes());
        inst.extend_from_slice(&0u16.to_le_bytes());
        inst.extend_from_slice(&156u16.to_le_bytes());
        inst.extend_from_slice(&0u16.to_le_bytes());
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1,
                offset: 0,
                name: "flyer".into(),
            }],
            procs: HashMap::from([(
                1,
                SceProc {
                    id: 1,
                    name: "flyer".into(),
                    local_vars: vec![],
                    inst,
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce.clone(), 1);
        let command = context.decode_next_cmd(false).unwrap();
        assert_eq!(command.debug(), "SceCommandKillFlyer { requested: false }");
        assert!(command.blocks_script());
        assert_eq!(
            context.decode_next_cmd(false).unwrap().debug(),
            "SceCommandXjPic"
        );
        assert!(context.proc_completed());
    }

    #[test]
    fn switch_rs_decodes_literals_and_variables_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![];
            for (flag, operand) in [(0, 4i32), (1, -1), (0, 13)] {
                inst.extend_from_slice(&102u16.to_le_bytes());
                inst.extend_from_slice(&(flag as u16).to_le_bytes());
                if flag == 0 {
                    inst.extend_from_slice(&operand.to_le_bytes());
                } else {
                    inst.extend_from_slice(&(operand as i16).to_le_bytes());
                }
            }
            inst.extend_from_slice(&156u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "switch".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "switch".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for expected in [
                "SceCommandSwitchRs(Literal(4))",
                "SceCommandSwitchRs(Variable(-1))",
                "SceCommandSwitchRs(Literal(13))",
            ] {
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(command.debug(), expected);
                assert!(!command.blocks_script());
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandXjPic"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn big_map_elements_decode_reversed_literals_and_variable_widths_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![];
            for (flag, option, id) in [(0, 2i32, 7i32), (3, -1, 4)] {
                inst.extend_from_slice(&125u16.to_le_bytes());
                inst.extend_from_slice(&(flag as u16).to_le_bytes());
                if flag & 2 != 0 {
                    inst.extend_from_slice(&(option as i16).to_le_bytes());
                } else {
                    inst.extend_from_slice(&option.to_le_bytes());
                }
                if flag & 1 != 0 {
                    inst.extend_from_slice(&(id as i16).to_le_bytes());
                } else {
                    inst.extend_from_slice(&id.to_le_bytes());
                }
            }
            inst.extend_from_slice(&156u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "map".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "map".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for expected in [
                "SceCommandSetBigMapElement { id: Literal(7), option: Literal(2) }",
                "SceCommandSetBigMapElement { id: Variable(4), option: Variable(-1) }",
            ] {
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(command.debug(), expected);
                assert!(!command.blocks_script());
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandXjPic"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn sword_skill_decodes_literals_and_variables_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![];
            for (flag, operand) in [(0, -2i32), (1, -1), (0, 0)] {
                inst.extend_from_slice(&138u16.to_le_bytes());
                inst.extend_from_slice(&(flag as u16).to_le_bytes());
                if flag == 0 {
                    inst.extend_from_slice(&operand.to_le_bytes());
                } else {
                    inst.extend_from_slice(&(operand as i16).to_le_bytes());
                }
            }
            inst.extend_from_slice(&156u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "sword".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "sword".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for expected in [
                "SceCommandSwordSkill(Literal(-2))",
                "SceCommandSwordSkill(Variable(-1))",
                "SceCommandSwordSkill(Literal(0))",
            ] {
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(command.debug(), expected);
                assert!(!command.blocks_script());
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandXjPic"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn menu_feature_commands_decode_in_both_titles_without_consuming_the_next_opcode() {
        for pal3a in [false, true] {
            let mut inst = vec![];
            for (cmd, flag, operand) in [(109, 0, -2i32), (110, 1, -1), (109, 1, 7), (110, 0, 0)] {
                inst.extend_from_slice(&(cmd as u16).to_le_bytes());
                inst.extend_from_slice(&(flag as u16).to_le_bytes());
                if flag == 0 {
                    inst.extend_from_slice(&operand.to_le_bytes());
                } else {
                    inst.extend_from_slice(&(operand as i16).to_le_bytes());
                }
            }
            inst.extend_from_slice(&156u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "menu".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "menu".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for expected in [
                "SceCommandMenuFeature { handbook: false, sword_page: Some(5), operand: Literal(-2) }",
                "SceCommandMenuFeature { handbook: true, sword_page: Some(6), operand: Variable(-1) }",
                "SceCommandMenuFeature { handbook: false, sword_page: Some(5), operand: Variable(7) }",
                "SceCommandMenuFeature { handbook: true, sword_page: Some(6), operand: Literal(0) }",
            ] {
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(command.debug(), expected);
                assert!(!command.blocks_script());
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandXjPic"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn screen_effect_decodes_literals_and_variables_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![];
            for (flag, operand) in [(0, 1i32), (1, -1), (0, 2)] {
                inst.extend_from_slice(&141u16.to_le_bytes());
                inst.extend_from_slice(&(flag as u16).to_le_bytes());
                if flag == 0 {
                    inst.extend_from_slice(&operand.to_le_bytes());
                } else {
                    inst.extend_from_slice(&(operand as i16).to_le_bytes());
                }
            }
            inst.extend_from_slice(&156u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "screen".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "screen".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for expected in [
                "SceCommandScreenEffect(Literal(1))",
                "SceCommandScreenEffect(Variable(-1))",
                "SceCommandScreenEffect(Literal(2))",
            ] {
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(command.debug(), expected);
                assert!(!command.blocks_script());
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandXjPic"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn hy_mode_decodes_literals_and_variables_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![];
            for (flag, operand) in [(0, -2i32), (1, -1), (0, 3)] {
                inst.extend_from_slice(&88u16.to_le_bytes());
                inst.extend_from_slice(&(flag as u16).to_le_bytes());
                if flag == 0 {
                    inst.extend_from_slice(&operand.to_le_bytes());
                } else {
                    inst.extend_from_slice(&(operand as i16).to_le_bytes());
                }
            }
            inst.extend_from_slice(&156u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "hy".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "hy".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for expected in [
                "SceCommandHyMode(Literal(-2))",
                "SceCommandHyMode(Variable(-1))",
                "SceCommandHyMode(Literal(3))",
            ] {
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(command.debug(), expected);
                assert!(!command.blocks_script());
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandXjPic"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn water_magic_decodes_literals_and_variables_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![];
            for (flag, operand) in [(0, -2i32), (1, -1), (0, 0)] {
                inst.extend_from_slice(&152u16.to_le_bytes());
                inst.extend_from_slice(&(flag as u16).to_le_bytes());
                if flag == 0 {
                    inst.extend_from_slice(&operand.to_le_bytes());
                } else {
                    inst.extend_from_slice(&(operand as i16).to_le_bytes());
                }
            }
            inst.extend_from_slice(&156u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "water".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "water".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for expected in [
                "SceCommandWaterMagic(Literal(-2))",
                "SceCommandWaterMagic(Variable(-1))",
                "SceCommandWaterMagic(Literal(0))",
            ] {
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(command.debug(), expected);
                assert!(!command.blocks_script());
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandXjPic"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn weather_decodes_literal_and_variable_operands_and_keeps_alignment_in_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![];
            for (cmd, flag, operand) in [(140, 0, -2i32), (151, 1, -1), (140, 1, 7), (151, 0, 0)] {
                inst.extend_from_slice(&(cmd as u16).to_le_bytes());
                inst.extend_from_slice(&(flag as u16).to_le_bytes());
                if flag == 0 {
                    inst.extend_from_slice(&operand.to_le_bytes());
                } else {
                    inst.extend_from_slice(&(operand as i16).to_le_bytes());
                }
            }
            inst.extend_from_slice(&156u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "weather".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "weather".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for expected in [
                "SceCommandWeather { snow: true, operand: Literal(-2) }",
                "SceCommandWeather { snow: false, operand: Variable(-1) }",
                "SceCommandWeather { snow: true, operand: Variable(7) }",
                "SceCommandWeather { snow: false, operand: Literal(0) }",
            ] {
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(command.debug(), expected);
                assert!(!command.blocks_script());
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandXjPic"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn xj_pic_decodes_without_operands_for_both_titles() {
        for pal3a in [false, true] {
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "picture".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "picture".into(),
                        local_vars: vec![],
                        inst: vec![156, 0, 0, 0, 25, 0, 0, 0],
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            let command = context.decode_next_cmd(pal3a).unwrap();
            assert_eq!(command.debug(), "SceCommandXjPic");
            assert!(!command.blocks_script());
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandTeam { open: true, advanced: false, waits: [], camera: None }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn caption_decodes_title_specific_wait_operand_and_preserves_alignment() {
        for pal3a in [false, true] {
            let mut inst = vec![86, 0, 0, 0];
            if pal3a {
                inst.extend_from_slice(&1i32.to_le_bytes());
            }
            inst.extend_from_slice(&17i32.to_le_bytes());
            inst.extend_from_slice(&4u16.to_le_bytes());
            inst.extend_from_slice(b"13E\0");
            inst.extend_from_slice(&25u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "caption".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "caption".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                format!(
                    "SceCommandCaption {{ name: \"13E\", rows: 17, wait: {}, started: false }}",
                    !pal3a
                )
            );
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandTeam { open: true, advanced: false, waits: [], camera: None }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_caption_decodes_for_both_titles() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        for (variable, pal3a, path, proc, offset, name, rows) in [
            (
                "PAL3_ASSET_PATH",
                false,
                "/scene/m22/m22.sce",
                1004,
                283,
                "13E",
                17,
            ),
            (
                "PAL3A_ASSET_PATH",
                true,
                "/scene/sce/Sce/m19.sce",
                2002,
                11221,
                "s14",
                17,
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let sce = Rc::new(sce_load_from_file(&vfs, path));
            let mut context = SceProcContext::new_from_id(sce, proc);
            context.program_counter = offset;
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                format!(
                    "SceCommandCaption {{ name: \"{name}\", rows: {rows}, wait: true, started: false }}"
                )
            );
        }
    }

    #[test]
    fn pal3a_opcode_183_consumes_all_operand_widths() {
        use ScalarOperand::{Literal, Variable};
        for flags in 0u16..4 {
            let mut inst = Vec::from(183u16.to_le_bytes());
            inst.extend(flags.to_le_bytes());
            if flags & 2 != 0 {
                inst.extend(3i16.to_le_bytes());
            } else {
                inst.extend(14i32.to_le_bytes());
            }
            if flags & 1 != 0 {
                inst.extend(5i16.to_le_bytes());
            } else {
                inst.extend([4, 0]);
                inst.extend(b"s82\0");
            }
            let end = inst.len();
            inst.extend([25, 0, 0, 0]);
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: String::new(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: String::new(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            let result = context.decode_next_cmd(true).unwrap();
            if flags & 1 != 0 {
                assert_eq!(result.debug(), "SceCommandNop");
            } else {
                let rows = if flags & 2 != 0 {
                    Variable(3)
                } else {
                    Literal(14)
                };
                assert_eq!(
                    result.debug(),
                    SceCommandCaptionContinuation::new("s82".into(), rows).debug()
                );
                assert!(result.blocks_script());
            }
            assert_eq!(context.program_counter, end);
            assert!(context.decode_next_cmd(true).is_some());
            assert!(context.proc_completed());
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_183_composes_the_two_q08_caption_textures() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        use mini_fs::StoreExt;
        use std::io::Read;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/q08.sce"));
        let mut context = SceProcContext::new_from_id(sce, 2002);
        context.program_counter = 4572;
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandCaption::new("s81".into(), 13, false).debug()
        );
        assert_eq!(context.program_counter, 4590);
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandCaptionContinuation::new("s82".into(), ScalarOperand::Literal(14)).debug()
        );
        assert_eq!(context.program_counter, 4604);
        for name in ["s81", "s82"] {
            let mut header = [0; 18];
            vfs.open(format!("/basedata/basedata/caption/{name}.tga"))
                .unwrap()
                .read_exact(&mut header)
                .unwrap();
            assert_eq!(u16::from_le_bytes([header[12], header[13]]), 1024);
            assert_eq!(u16::from_le_bytes([header[14], header[15]]), 256);
        }
    }

    #[test]
    fn load_act_decodes_action_before_role_and_preserves_the_next_command_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![150, 0, 0, 0, 4, 0];
            inst.extend_from_slice(b"z04\0");
            inst.extend_from_slice(&2i32.to_le_bytes());
            inst.extend_from_slice(&150u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            inst.extend_from_slice(&4u16.to_le_bytes());
            inst.extend_from_slice(b"z05\0");
            inst.extend_from_slice(&(-1i32).to_le_bytes());
            inst.extend_from_slice(&25u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "load".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "load".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for (role, action) in [(2, "z04"), (-1, "z05")] {
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(
                    command.debug(),
                    format!("SceCommandLoadAct {{ role: {role}, action: \"{action}\" }}")
                );
                assert!(!command.blocks_script());
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandTeam { open: true, advanced: false, waits: [], camera: None }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn init_flower_decodes_without_operands_for_both_titles() {
        for pal3a in [false, true] {
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "flower".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "flower".into(),
                        local_vars: vec![],
                        inst: vec![159, 0, 0, 0, 25, 0, 0, 0],
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            let command = context.decode_next_cmd(pal3a).unwrap();
            assert_eq!(command.debug(), "SceCommandInitFlower");
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, 4);
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandTeam { open: true, advanced: false, waits: [], camera: None }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn obj_not_load_decodes_ids_and_preserves_the_next_command_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![158, 0, 0, 0];
            inst.extend_from_slice(&(-1i32).to_le_bytes());
            inst.extend_from_slice(&158u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            inst.extend_from_slice(&9i32.to_le_bytes());
            inst.extend_from_slice(&158u16.to_le_bytes());
            inst.extend_from_slice(&1u16.to_le_bytes());
            inst.extend_from_slice(&(-1i16).to_le_bytes());
            inst.extend_from_slice(&25u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "skip".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "skip".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for id in ["Literal(-1)", "Literal(9)", "Variable(-1)"] {
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(
                    command.debug(),
                    format!("SceCommandObjNotLoad {{ id: {id} }}")
                );
                assert!(!command.blocks_script());
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandTeam { open: true, advanced: false, waits: [], camera: None }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn note_decodes_text_and_preserves_the_next_command_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![68, 0, 0, 0, 6, 0];
            inst.extend_from_slice(b"hello\0");
            inst.extend_from_slice(&25u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "note".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "note".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            let command = context.decode_next_cmd(pal3a).unwrap();
            assert_eq!(command.debug(), "SceCommandNote { text: \"hello\" }");
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, 12);
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandTeam { open: true, advanced: false, waits: [], camera: None }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn open_door_decodes_one_object_operand_for_both_titles() {
        for pal3a in [false, true] {
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "door".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "door".into(),
                        local_vars: vec![],
                        inst: vec![87, 0, 0, 0, 3, 0, 0, 0, 25, 0, 0, 0],
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            let command = context.decode_next_cmd(pal3a).unwrap();
            assert_eq!(
                command.debug(),
                "SceCommandOpenDoor { id: 3, attached: false }"
            );
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, 8);
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandTeam { open: true, advanced: false, waits: [], camera: None }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_open_door_decodes_for_both_titles() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        for (variable, pal3a, path, proc, offset, id) in [
            ("PAL3_ASSET_PATH", false, "/scene/q01/Q01.sce", 369, 32, 4),
            (
                "PAL3A_ASSET_PATH",
                true,
                "/scene/sce/Sce/q10.sce",
                1001,
                70,
                1,
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let sce = Rc::new(sce_load_from_file(&vfs, path));
            let mut context = SceProcContext::new_from_id(sce, proc);
            context.program_counter = offset;
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                format!("SceCommandOpenDoor {{ id: {id}, attached: false }}")
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_completion_save_decodes_before_switch_to_menu() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/m19.sce"));
        for (proc, offset) in [(2003, 20074), (2004, 3851), (2005, 5346)] {
            let mut context = SceProcContext::new_from_id(sce.clone(), proc);
            context.program_counter = offset;
            let completion = context.decode_next_cmd(true).unwrap();
            assert_eq!(completion.debug(), SceCommandCompletionSave.debug());
            assert!(!completion.blocks_script());
            assert_eq!(context.program_counter, offset + 4);
            assert_eq!(
                context.decode_next_cmd(true).unwrap().debug(),
                SceCommandSwitch2Menu.debug()
            );
            assert_eq!(context.program_counter, offset + 8);
        }
    }

    #[test]
    fn switch_to_menu_decodes_without_operands_for_both_titles() {
        for pal3a in [false, true] {
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "menu".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "menu".into(),
                        local_vars: vec![],
                        inst: vec![147, 0, 0, 0, 25, 0, 0, 0],
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            let command = context.decode_next_cmd(pal3a).unwrap();
            assert_eq!(command.debug(), "SceCommandSwitch2Menu");
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, 4);
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandTeam { open: true, advanced: false, waits: [], camera: None }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn dist_decodes_native_variable_flags_and_literal_widths_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![];
            for (flags, rhs, lhs) in [
                (3u16, 1i32, 0i32),
                (1, 123456, 2),
                (2, 3, -123456),
                (0, 123456, -123456),
            ] {
                inst.extend_from_slice(&130u16.to_le_bytes());
                inst.extend_from_slice(&flags.to_le_bytes());
                if flags & 2 != 0 {
                    inst.extend_from_slice(&(rhs as i16).to_le_bytes());
                } else {
                    inst.extend_from_slice(&rhs.to_le_bytes());
                }
                if flags & 1 != 0 {
                    inst.extend_from_slice(&(lhs as i16).to_le_bytes());
                } else {
                    inst.extend_from_slice(&lhs.to_le_bytes());
                }
            }
            inst.extend_from_slice(&25u16.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "dist".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "dist".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for (lhs, rhs) in [
                ("Variable(0)", "Variable(1)"),
                ("Variable(2)", "Literal(123456)"),
                ("Literal(-123456)", "Variable(3)"),
                ("Literal(-123456)", "Literal(123456)"),
            ] {
                assert_eq!(
                    context.decode_next_cmd(pal3a).unwrap().debug(),
                    format!("SceCommandDist {{ lhs: {lhs}, rhs: {rhs} }}")
                );
            }
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandTeam { open: true, advanced: false, waits: [], camera: None }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_dist_decodes_two_variable_operands() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/m24/m24.sce"));
        let mut context = SceProcContext::new_from_id(sce, 1004);
        context.program_counter = 6424;
        assert_eq!(
            context.decode_next_cmd(false).unwrap().debug(),
            "SceCommandDist { lhs: Variable(0), rhs: Variable(1) }"
        );
        assert_eq!(context.program_counter, 6432);
    }

    #[test]
    fn world_rotation_decodes_native_operand_order_and_title_specific_duration() {
        for pal3a in [false, true] {
            let mut inst = Vec::new();
            if pal3a {
                inst.extend_from_slice(&[117, 0, 0, 0]);
                for value in [1i32, 7, 3, -2, 1] {
                    inst.extend_from_slice(&value.to_le_bytes());
                }
            } else {
                inst.extend_from_slice(&[117, 0, 0, 0]);
                for value in [3i32, -2, 1] {
                    inst.extend_from_slice(&value.to_le_bytes());
                }
            }
            inst.extend_from_slice(&[128, 0, 0, 0]);
            for value in [6i32, 5, -4] {
                inst.extend_from_slice(&value.to_le_bytes());
            }
            inst.extend_from_slice(&[25, 0, 0, 0]);
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "rotation".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "rotation".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                format!(
                    "SceCommandWorldRotation {{ target: Vec3 {{ x: 1.0, y: -2.0, z: 3.0 }}, duration: {}.0, easing: {}, inverse: false, elapsed: None, finished: false }}",
                    if pal3a { 7 } else { 5 },
                    if pal3a { 1 } else { 0 },
                )
            );
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandWorldRotation { target: Vec3 { x: -4.0, y: 5.0, z: 6.0 }, duration: 5.0, easing: 1, inverse: true, elapsed: None, finished: false }"
            );
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandTeam { open: true, advanced: false, waits: [], camera: None }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_world_rotation_decodes_for_both_titles() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        for (variable, pal3a, path, proc, offset, expected) in [
            (
                "PAL3_ASSET_PATH",
                false,
                "/scene/m15/m15.sce",
                117,
                20,
                "SceCommandWorldRotation { target: Vec3 { x: 0.0, y: 0.0, z: -40.0 }, duration: 5.0, easing: 1, inverse: true, elapsed: None, finished: false }",
            ),
            (
                "PAL3_ASSET_PATH",
                false,
                "/scene/m15/m15.sce",
                117,
                155,
                "SceCommandWorldRotation { target: Vec3 { x: 0.0, y: 0.0, z: 40.0 }, duration: 5.0, easing: 0, inverse: false, elapsed: None, finished: false }",
            ),
            (
                "PAL3A_ASSET_PATH",
                true,
                "/scene/sce/Sce/m13.sce",
                1001,
                24,
                "SceCommandWorldRotation { target: Vec3 { x: 0.0, y: 0.0, z: -40.0 }, duration: 4.0, easing: 1, inverse: false, elapsed: None, finished: false }",
            ),
            (
                "PAL3A_ASSET_PATH",
                true,
                "/scene/sce/Sce/m13.sce",
                1001,
                130,
                "SceCommandWorldRotation { target: Vec3 { x: 0.0, y: 0.0, z: 40.0 }, duration: 4.0, easing: 0, inverse: false, elapsed: None, finished: false }",
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let sce = Rc::new(sce_load_from_file(&vfs, path));
            let mut context = SceProcContext::new_from_id(sce, proc);
            context.program_counter = offset;
            assert_eq!(context.decode_next_cmd(pal3a).unwrap().debug(), expected);
        }
    }

    #[test]
    fn set_role_texture_decodes_string_before_role_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![116, 0, 0, 0, 5, 0];
            inst.extend_from_slice(b"101A\0");
            inst.extend_from_slice(&2i32.to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "texture".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "texture".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "SceCommandSetRoleTexture { role: 2, texture: \"101A\" }"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn scene_effect_commands_decode_positions_roles_spawns_and_preloads_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = Vec::new();
            for (opcode, operands) in [
                (
                    142u16,
                    vec![1_f32.to_bits(), 2_f32.to_bits(), 3_f32.to_bits()],
                ),
                (144, vec![2]),
                (148, vec![205]),
                (143, vec![205]),
            ] {
                inst.extend_from_slice(&opcode.to_le_bytes());
                inst.extend_from_slice(&0u16.to_le_bytes());
                for operand in operands {
                    inst.extend_from_slice(&operand.to_le_bytes());
                }
            }
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "effect".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "effect".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            for expected in [
                "Position(Vec3 { x: 1.0, y: 2.0, z: 3.0 })",
                "Role(2)",
                "Load(205)",
                "Spawn(205)",
            ] {
                assert_eq!(context.decode_next_cmd(pal3a).unwrap().debug(), expected);
            }
            assert!(context.proc_completed());
        }
    }

    #[test]
    fn camera_yaw_decodes_radians_without_conversion_for_both_titles() {
        for pal3a in [false, true] {
            let mut inst = vec![155, 0, 0, 0];
            inst.extend((-4.37_f32).to_le_bytes());
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "yaw".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "yaw".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                "Yaw(-4.37)"
            );
            assert!(context.proc_completed());
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_camera_yaw_decodes_for_both_titles() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        for (variable, pal3a, path, proc, offset, expected) in [
            (
                "PAL3_ASSET_PATH",
                false,
                "/scene/m22/m22.sce",
                1005,
                4257,
                0.64_f32,
            ),
            (
                "PAL3A_ASSET_PATH",
                true,
                "/scene/sce/Sce/m14.sce",
                2001,
                2570,
                1.45_f32,
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let sce = Rc::new(sce_load_from_file(&vfs, path));
            let mut context = SceProcContext::new_from_id(sce, proc);
            context.program_counter = offset;
            assert_eq!(
                context.decode_next_cmd(pal3a).unwrap().debug(),
                format!("Yaw({expected:?})")
            );
        }
    }

    #[test]
    fn favor_queries_decode_native_operand_widths_for_both_titles() {
        for pal3a in [false, true] {
            for (opcode, flags, operands, expected) in [
                (
                    50,
                    0,
                    vec![3, 0, 0, 0, 2, 0, 0, 0],
                    "SceCommandGetFavor { variable: 3, role: Literal(2) }",
                ),
                (
                    50,
                    1,
                    vec![0, 0, 1, 0, 0, 0],
                    "SceCommandGetFavor { variable: 0, role: Literal(1) }",
                ),
                (
                    50,
                    2,
                    vec![0, 0, 67, 0, 0, 0],
                    "SceCommandGetFavor { variable: 0, role: Variable(67) }",
                ),
                (
                    52,
                    0,
                    vec![214, 0, 0, 0],
                    "SceCommandGetFavorite { variable: 214 }",
                ),
                (52, 1, vec![0, 0], "SceCommandGetFavorite { variable: 0 }"),
            ] {
                let mut inst = vec![opcode, 0, flags, 0];
                inst.extend(operands);
                let sce = Rc::new(SceFile {
                    proc_num: 1,
                    proc_headers: vec![SceProcHeader {
                        id: 1,
                        offset: 0,
                        name: "favor".into(),
                    }],
                    procs: HashMap::from([(
                        1,
                        SceProc {
                            id: 1,
                            name: "favor".into(),
                            local_vars: vec![],
                            inst,
                        },
                    )]),
                });
                let mut context = SceProcContext::new_from_id(sce, 1);
                assert_eq!(context.decode_next_cmd(pal3a).unwrap().debug(), expected);
                assert!(context.proc_completed());
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_favor_queries_decode_for_both_titles() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        for (variable, pal3a, path, proc, offset, opcode) in [
            (
                "PAL3_ASSET_PATH",
                false,
                "/scene/m22/m22.sce",
                1001,
                1552,
                50,
            ),
            (
                "PAL3_ASSET_PATH",
                false,
                "/scene/m22/m22.sce",
                1001,
                1696,
                52,
            ),
            (
                "PAL3A_ASSET_PATH",
                true,
                "/scene/sce/Sce/q10.sce",
                2001,
                288,
                50,
            ),
            (
                "PAL3A_ASSET_PATH",
                true,
                "/scene/sce/Sce/q10.sce",
                2001,
                3562,
                52,
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let sce = Rc::new(sce_load_from_file(&vfs, path));
            let mut context = SceProcContext::new_from_id(sce, proc);
            context.program_counter = offset;
            assert_eq!(
                i16::from_le_bytes(
                    context.sce.procs[&proc].inst[offset..offset + 2]
                        .try_into()
                        .unwrap(),
                ),
                opcode
            );
            let command = context.decode_next_cmd(pal3a).unwrap();
            assert!(command.debug().starts_with(if opcode == 50 {
                "SceCommandGetFavor"
            } else {
                "SceCommandGetFavorite"
            }));
            assert_eq!(
                context.program_counter,
                offset + if opcode == 50 { 10 } else { 6 }
            );
        }
    }

    #[test]
    fn give_cloth_distinguishes_variable_and_literal_operands_for_both_titles() {
        for pal3a in [false, true] {
            for (flags, operand, expected) in [
                (1, vec![0, 0], "SceCommandGiveCloth { variable: Some(0) }"),
                (
                    0,
                    41i32.to_le_bytes().to_vec(),
                    "SceCommandGiveCloth { variable: None }",
                ),
            ] {
                let mut inst = vec![149, 0, flags, 0];
                inst.extend(operand);
                let sce = Rc::new(SceFile {
                    proc_num: 1,
                    proc_headers: vec![SceProcHeader {
                        id: 1,
                        offset: 0,
                        name: "cloth".into(),
                    }],
                    procs: HashMap::from([(
                        1,
                        SceProc {
                            id: 1,
                            name: "cloth".into(),
                            local_vars: vec![],
                            inst,
                        },
                    )]),
                });
                let mut context = SceProcContext::new_from_id(sce, 1);
                assert_eq!(context.decode_next_cmd(pal3a).unwrap().debug(), expected);
                assert!(context.proc_completed());
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_give_cloth_operands_match_both_titles() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        for (variable, pal3a, path, proc, offset, expected) in [
            (
                "PAL3_ASSET_PATH",
                false,
                "/scene/Q01/Q01.sce",
                1015,
                250,
                "SceCommandGiveCloth { variable: Some(0) }",
            ),
            (
                "PAL3A_ASSET_PATH",
                true,
                "/scene/sce/Sce/q01.sce",
                2002,
                5105,
                "SceCommandGiveCloth { variable: None }",
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let sce = Rc::new(sce_load_from_file(&vfs, path));
            let mut context = SceProcContext::new_from_id(sce, proc);
            context.program_counter = offset;
            assert_eq!(context.decode_next_cmd(pal3a).unwrap().debug(), expected);
        }
    }

    #[test]
    fn team_variants_decode_for_both_titles() {
        for pal3a in [false, true] {
            for (opcode, open, advanced) in [
                (25, true, false),
                (26, false, false),
                (211, true, true),
                (212, false, true),
            ] {
                let sce = Rc::new(SceFile {
                    proc_num: 1,
                    proc_headers: vec![SceProcHeader {
                        id: 1,
                        offset: 0,
                        name: "team".into(),
                    }],
                    procs: HashMap::from([(
                        1,
                        SceProc {
                            id: 1,
                            name: "team".into(),
                            local_vars: vec![],
                            inst: [opcode, 0, 0, 0].to_vec(),
                        },
                    )]),
                });
                let mut context = SceProcContext::new_from_id(sce, 1);
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(
                    command.debug(),
                    format!(
                        "SceCommandTeam {{ open: {open}, advanced: {advanced}, waits: [], camera: None }}"
                    )
                );
                assert!(command.blocks_script());
                assert!(context.proc_completed());
            }
        }
    }

    #[test]
    fn role_scale_and_overlap_decode_for_both_titles() {
        for pal3a in [false, true] {
            for (opcode, value, expected) in [
                (205, 1u32, "SceCommandRoleOverlap { role_id: 2, value: 1 }"),
                (
                    206,
                    0.5_f32.to_bits(),
                    "SceCommandRoleScale { role_id: 2, scale: 0.5 }",
                ),
            ] {
                let mut inst = vec![opcode, 0, 0, 0];
                inst.extend(value.to_le_bytes());
                inst.extend(2u32.to_le_bytes());
                let sce = Rc::new(SceFile {
                    proc_num: 1,
                    proc_headers: vec![SceProcHeader {
                        id: 1,
                        offset: 0,
                        name: "role".into(),
                    }],
                    procs: HashMap::from([(
                        1,
                        SceProc {
                            id: 1,
                            name: "role".into(),
                            local_vars: vec![],
                            inst,
                        },
                    )]),
                });
                let mut context = SceProcContext::new_from_id(sce, 1);
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(command.debug(), expected);
                assert!(!command.blocks_script());
            }
        }
    }

    #[test]
    fn role_control_commands_decode_for_both_titles() {
        for pal3a in [false, true] {
            for (opcode, operands, expected) in [
                (204, vec![2i32], "SceCommandRoleCtrl { role_id: 2 }"),
                (
                    207,
                    vec![-7, 2],
                    "SceCommandRoleActAutoStand { role_id: 2, auto_play_idle: -7 }",
                ),
            ] {
                let mut inst = vec![opcode, 0, 0, 0];
                for operand in operands {
                    inst.extend(operand.to_le_bytes());
                }
                let sce = Rc::new(SceFile {
                    proc_num: 1,
                    proc_headers: vec![SceProcHeader {
                        id: 1,
                        offset: 0,
                        name: "role".into(),
                    }],
                    procs: HashMap::from([(
                        1,
                        SceProc {
                            id: 1,
                            name: "role".into(),
                            local_vars: vec![],
                            inst,
                        },
                    )]),
                });
                let mut context = SceProcContext::new_from_id(sce, 1);
                let command = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(command.debug(), expected);
                assert!(!command.blocks_script());
                assert!(context.proc_completed());
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_role_scale_and_overlap_decode_for_both_titles() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        for (variable, pal3a, path, proc, offset, opcode) in [
            (
                "PAL3_ASSET_PATH",
                false,
                "/scene/m22/m22.sce",
                1005,
                46,
                205,
            ),
            (
                "PAL3_ASSET_PATH",
                false,
                "/scene/Q07/Q07.sce",
                1302,
                4640,
                206,
            ),
            (
                "PAL3A_ASSET_PATH",
                true,
                "/scene/sce/Sce/q04.sce",
                1029,
                1017,
                205,
            ),
            (
                "PAL3A_ASSET_PATH",
                true,
                "/scene/sce/Sce/q04.sce",
                1029,
                4238,
                206,
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let sce = Rc::new(sce_load_from_file(&vfs, path));
            let mut context = SceProcContext::new_from_id(sce, proc);
            context.program_counter = offset;
            let current = i16::from_le_bytes(
                context.sce.procs[&proc].inst[offset..offset + 2]
                    .try_into()
                    .unwrap(),
            );
            assert_eq!(current, opcode, "{path} proc {proc} offset {offset}");
            let command = context.decode_next_cmd(pal3a).unwrap();
            let name = if opcode == 205 {
                "SceCommandRoleOverlap"
            } else {
                "SceCommandRoleScale"
            };
            assert!(command.debug().starts_with(name), "{path} proc {proc}");
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_team_commands_decode_for_both_titles() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        for (variable, pal3a, path, proc, opcode) in [
            ("PAL3_ASSET_PATH", false, "/scene/m22/m22.sce", 1001, 25),
            ("PAL3_ASSET_PATH", false, "/scene/m22/m22.sce", 1001, 26),
            ("PAL3_ASSET_PATH", false, "/scene/m11/m11.sce", 2030, 211),
            ("PAL3_ASSET_PATH", false, "/scene/Q08/Q08.sce", 2027, 212),
            ("PAL3A_ASSET_PATH", true, "/scene/sce/Sce/m12.sce", 2001, 25),
            ("PAL3A_ASSET_PATH", true, "/scene/sce/Sce/m10.sce", 2001, 26),
        ] {
            let root = std::env::var(variable).unwrap();
            let vfs = packfs::init_virtual_fs(&root, None);
            let sce = Rc::new(sce_load_from_file(&vfs, path));
            let mut context = SceProcContext::new_from_id(sce, proc);
            let mut found = false;
            while !context.proc_completed() {
                let pc = context.program_counter;
                let current = i16::from_le_bytes(
                    context.sce.procs[&proc].inst[pc..pc + 2]
                        .try_into()
                        .unwrap(),
                );
                let command = context.decode_next_cmd(pal3a).unwrap();
                if current == opcode {
                    assert_eq!(
                        command.debug(),
                        format!(
                            "SceCommandTeam {{ open: {}, advanced: {}, waits: [], camera: None }}",
                            matches!(opcode, 25 | 211),
                            matches!(opcode, 211 | 212),
                        )
                    );
                    found = true;
                    break;
                }
            }
            assert!(found, "{path} proc {proc} opcode {opcode}");
        }
    }

    #[test]
    fn scripted_climb_decodes_in_stack_order_and_blocks_following_commands() {
        for (encoded, description) in [
            (
                &[74, 0, 0, 0, 1, 0, 0, 0, 6, 0, 0, 0][..],
                "SceCommandClimb { object: Literal(6), direction: Literal(1), waiting: false }",
            ),
            (
                &[74, 0, 2, 0, 3, 0, 6, 0, 0, 0][..],
                "SceCommandClimb { object: Literal(6), direction: Variable(3), waiting: false }",
            ),
        ] {
            let mut inst = encoded.to_vec();
            inst.extend([2, 0, 0, 0, 2, 0, 0, 0]);
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 113,
                    offset: 0,
                    name: "test".into(),
                }],
                procs: HashMap::from([(
                    113,
                    SceProc {
                        id: 113,
                        name: "test".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            for pal3a in [false, true] {
                let mut context = SceProcContext::new_from_id(sce.clone(), 113);
                let cmd = context.decode_next_cmd(pal3a).unwrap();
                assert_eq!(cmd.debug(), description);
                assert!(cmd.blocks_script());
                assert_eq!(
                    context.decode_next_cmd(pal3a).unwrap().debug(),
                    "SceCommandScriptRunMode { mode: Literal(2) }"
                );
                assert!(context.proc_completed());
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_ghost_hunt_entry_decodes_without_consuming_the_return_jump() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = crate::openpal3::loaders::sce_loader::sce_load_from_file(
            &vfs,
            "/scene/sce/Sce/q09.sce",
        );
        let mut context = SceProcContext::new_from_id(Rc::new(sce), 1801);
        while context.program_counter < 0x13c {
            context.decode_next_cmd(true).unwrap();
        }
        assert_eq!(context.program_counter, 0x13c);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                context.decode_next_cmd(false)
            }))
            .is_err()
        );
        let entry = context.decode_next_cmd(true).unwrap();
        assert!(entry.debug().starts_with("SceCommandGhostHuntEntry"));
        assert!(entry.blocks_script());
        assert_eq!(context.program_counter, 0x140);
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            "SceCommandGoto { addr: 328 }"
        );
        assert!(context.proc_completed());
    }

    #[test]
    fn native_fog_and_fade_commands_decode_in_stack_order() {
        let mut inst = Vec::new();
        let mut push = |opcode: u16, operands: &[u32]| {
            inst.extend_from_slice(&opcode.to_le_bytes());
            inst.extend_from_slice(&0u16.to_le_bytes());
            for value in operands {
                inst.extend_from_slice(&value.to_le_bytes());
            }
        };
        push(135, &[42]);
        push(136, &[43]);
        push(139, &[255, 128, 0, (-20.0f32).to_bits()]);
        push(
            162,
            &[255., 0., 128., 255., 2., 200., 40.].map(f32::to_bits),
        );
        push(162, &[255., 0., 0., 0., 0., 200., 40.].map(f32::to_bits));
        push(2, &[1]);
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1701,
                offset: 0,
                name: "test".into(),
            }],
            procs: HashMap::from([(
                1701,
                SceProc {
                    id: 1701,
                    name: "test".into(),
                    local_vars: vec![],
                    inst,
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 1701);
        for expected in [
            "SceCommandRoleFade { role_id: 42, fade_in: false }",
            "SceCommandRoleFade { role_id: 43, fade_in: true }",
            "SceCommandPal3Fog(Some(Height { color: [0.0, 0.5019608, 1.0], plane_offset: -20.0, affects_vertex_color: false }))",
            "SceCommandPal3Fog(Some(Depth { color: [1.0, 0.5019608, 0.0], start: 40.0, end: 200.0, strength: 1.0 }))",
            "SceCommandPal3Fog(None)",
            "SceCommandScriptRunMode { mode: Literal(1) }",
        ] {
            assert_eq!(context.get_next_cmd().unwrap().debug(), expected);
        }
        assert!(context.get_next_cmd().is_none());
    }

    #[test]
    fn native_comparison_operands_preserve_following_commands() {
        for opcode in 6i16..=11 {
            for lhs_ref in [None, Some(0i16), Some(-32768)] {
                for rhs_ref in [None, Some(1i16), Some(-32767)] {
                    let flags = i16::from(lhs_ref.is_some()) | (i16::from(rhs_ref.is_some()) << 1);
                    let mut inst = opcode.to_le_bytes().to_vec();
                    inst.extend_from_slice(&flags.to_le_bytes());
                    for (reference, value) in [(rhs_ref, i32::MIN), (lhs_ref, -1i32)] {
                        if let Some(var) = reference {
                            inst.extend_from_slice(&var.to_le_bytes());
                        } else {
                            inst.extend_from_slice(&value.to_le_bytes());
                        }
                    }
                    let next_pc = inst.len();
                    inst.extend_from_slice(&[2, 0, 0, 0, 1, 0, 0, 0]);
                    let sce = Rc::new(SceFile {
                        proc_num: 1,
                        proc_headers: vec![SceProcHeader {
                            id: 1701,
                            offset: 0,
                            name: "test".into(),
                        }],
                        procs: HashMap::from([(
                            1701,
                            SceProc {
                                id: 1701,
                                name: "test".into(),
                                local_vars: vec![],
                                inst,
                            },
                        )]),
                    });
                    let mut context = SceProcContext::new_from_id(sce, 1701);
                    let expected = SceCommandNativeCmp::new(
                        opcode,
                        lhs_ref
                            .map(ScalarOperand::Variable)
                            .unwrap_or(ScalarOperand::Literal(-1)),
                        rhs_ref
                            .map(ScalarOperand::Variable)
                            .unwrap_or(ScalarOperand::Literal(i32::MIN)),
                    );
                    assert_eq!(
                        context.get_next_cmd().unwrap().debug(),
                        format!("{expected:?}")
                    );
                    assert_eq!(context.program_counter, next_pc);
                    assert_eq!(
                        context.get_next_cmd().unwrap().debug(),
                        "SceCommandScriptRunMode { mode: Literal(1) }"
                    );
                    assert!(context.get_next_cmd().is_none());
                }
            }
        }
    }

    #[test]
    fn native_assignment_and_condition_widths_preserve_following_commands() {
        let mut inst = Vec::new();
        for flags in 0u16..4 {
            inst.extend_from_slice(&13u16.to_le_bytes());
            inst.extend_from_slice(&flags.to_le_bytes());
            if flags & 2 != 0 {
                inst.extend_from_slice(&(-32768i16).to_le_bytes());
            } else {
                inst.extend_from_slice(&7i32.to_le_bytes());
            }
            if flags & 1 != 0 {
                inst.extend_from_slice(&1i16.to_le_bytes());
            } else {
                inst.extend_from_slice(&99i32.to_le_bytes());
            }
        }
        inst.extend_from_slice(&[4, 0, 0, 0, 18, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0]);
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1701,
                offset: 0,
                name: "test".into(),
            }],
            procs: HashMap::from([(
                1701,
                SceProc {
                    id: 1701,
                    name: "test".into(),
                    local_vars: vec![],
                    inst,
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 1701);
        for (index, end) in [12, 22, 32, 40].into_iter().enumerate() {
            let command = context.get_next_cmd().unwrap();
            if index == 1 {
                assert_eq!(
                    command.debug(),
                    "SceCommandLet { var: 1, value: Literal(7) }"
                );
            } else if index == 3 {
                assert_eq!(
                    command.debug(),
                    "SceCommandLet { var: 1, value: Variable(-32768) }"
                );
            }
            assert_eq!(context.program_counter, end);
        }
        assert_eq!(
            context.get_next_cmd().unwrap().debug(),
            "SceCommandFop { action: Clear }"
        );
        assert_eq!(
            context.get_next_cmd().unwrap().debug(),
            "SceCommandFop { action: Not }"
        );
        assert_eq!(context.program_counter, 48);
        assert_eq!(
            context.get_next_cmd().unwrap().debug(),
            "SceCommandScriptRunMode { mode: Literal(1) }"
        );
        assert!(context.get_next_cmd().is_none());
    }
}

mod data_read {
    use byteorder::{LittleEndian, ReadBytesExt};

    pub(super) fn i16(context: &mut super::SceProcContext) -> i16 {
        context.read(2).read_i16::<LittleEndian>().unwrap()
    }

    pub(super) fn i32(context: &mut super::SceProcContext) -> i32 {
        context.read(4).read_i32::<LittleEndian>().unwrap()
    }

    pub(super) fn u32(context: &mut super::SceProcContext) -> u32 {
        context.read(4).read_u32::<LittleEndian>().unwrap()
    }

    pub(super) fn f32(context: &mut super::SceProcContext) -> f32 {
        context.read(4).read_f32::<LittleEndian>().unwrap()
    }

    pub(super) fn u16(context: &mut super::SceProcContext) -> u16 {
        context.read(2).read_u16::<LittleEndian>().unwrap()
    }

    pub(super) fn string(context: &mut super::SceProcContext) -> String {
        let len = u16(context);
        context.read_string(len as usize)
    }

    pub(super) fn list(context: &mut super::SceProcContext) -> Vec<String> {
        let len = context.read(2).read_u16::<LittleEndian>().unwrap();
        (0..len)
            .map(|_| {
                let _ = context.read(1);
                string(context)
            })
            .collect()
    }
}

#[cfg(test)]
mod gameplay_tests {
    use super::*;
    use crate::openpal3::loaders::sce_loader::{SceProc, SceProcHeader};

    #[test]
    fn pal3a_portrait_choice_consumes_reference_and_literal_operands() {
        for flags in 0..4_u16 {
            for result_flags in [0_u16, 1] {
                let mut inst = Vec::from(185u16.to_le_bytes());
                inst.extend(flags.to_le_bytes());
                let mut operand = |bit, literal: i32, reference: i16| {
                    if bit & flags == 0 {
                        inst.extend(literal.to_le_bytes());
                        ScalarOperand::Literal(literal)
                    } else {
                        inst.extend(reference.to_le_bytes());
                        ScalarOperand::Variable(reference)
                    }
                };
                let right = operand(2, 2, 2);
                let left = operand(1, 5, -32765);
                let choice_end = inst.len();
                inst.extend(186u16.to_le_bytes());
                inst.extend(result_flags.to_le_bytes());
                let result = if result_flags == 0 {
                    inst.extend(9i32.to_le_bytes());
                    ScalarOperand::Literal(9)
                } else {
                    inst.extend(3i16.to_le_bytes());
                    ScalarOperand::Variable(3)
                };
                let result_end = inst.len();
                inst.extend([5, 0, 0, 0, 0, 0, 0, 0]);
                let sce = Rc::new(SceFile {
                    proc_num: 1,
                    proc_headers: vec![SceProcHeader {
                        id: 1,
                        offset: 0,
                        name: "choice".into(),
                    }],
                    procs: HashMap::from([(
                        1,
                        SceProc {
                            id: 1,
                            name: "choice".into(),
                            local_vars: vec![],
                            inst,
                        },
                    )]),
                });
                let mut context = SceProcContext::new_from_id(sce, 1);
                let choice = context.decode_next_cmd(true).unwrap();
                assert!(choice.blocks_script());
                assert_eq!(
                    choice.debug(),
                    SceCommandPortraitChoice::new(left, right).debug()
                );
                assert_eq!(context.program_counter, choice_end);
                let getter = context.decode_next_cmd(true).unwrap();
                assert!(!getter.blocks_script());
                assert_eq!(getter.debug(), SceCommandGetPortraitChoice(result).debug());
                assert_eq!(context.program_counter, result_end);
                assert!(context.decode_next_cmd(true).is_some());
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_portrait_choices_read_their_result_at_all_twelve_call_sites() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        use mini_fs::StoreExt;
        use std::io::Read;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        for (file, records) in [
            ("m03", &[(3002, 551, 2, 5, 0)][..]),
            ("m17", &[(3001, 998, 4, 6, 1)][..]),
            ("q01", &[(3001, 3865, 2, 5, 1)][..]),
            ("q02", &[(3006, 1025, 1, 3, 0)][..]),
            ("q06", &[(3001, 1122, 5, 3, 0)][..]),
            (
                "q07",
                &[
                    (1015, 733, 0, 5, 0),
                    (3001, 1261, 5, 1, 0),
                    (3002, 1273, 5, 1, 0),
                ][..],
            ),
            (
                "q09",
                &[
                    (3005, 2218, 4, 0, 0),
                    (3008, 2700, 0, 4, 1),
                    (3013, 3349, 5, 0, 0),
                ][..],
            ),
            ("q10", &[(1027, 4820, 3, 5, 0)][..]),
        ] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                &format!("/scene/sce/Sce/{file}.sce"),
            ));
            for &(procedure, offset, right, left, local) in records {
                let mut context = SceProcContext::new_from_id(sce.clone(), procedure);
                context.program_counter = offset;
                let choice = SceCommandPortraitChoice::new(
                    ScalarOperand::Literal(left),
                    ScalarOperand::Literal(right),
                );
                assert_eq!(
                    context.decode_next_cmd(true).unwrap().debug(),
                    choice.debug()
                );
                assert_eq!(context.program_counter, offset + 12);
                assert_eq!(
                    context.decode_next_cmd(true).unwrap().debug(),
                    SceCommandGetPortraitChoice(ScalarOperand::Variable(local)).debug()
                );
                assert_eq!(context.program_counter, offset + 18);
            }
        }
        let mut stems = vec!["XZ".to_string()];
        for portrait in ["DE", "JING", "NAI", "WEI", "XIE", "YOU", "YUE"] {
            stems.extend((0..3).map(|frame| format!("XZ_{portrait}{frame}")));
        }
        for stem in stems {
            let path = format!("/basedata/basedata/ui/scene/{stem}.tga");
            let mut header = [0; 18];
            vfs.open(&path)
                .unwrap_or_else(|_| panic!("missing {path}"))
                .read_exact(&mut header)
                .unwrap();
            assert_ne!(header[12..14], [0, 0], "{path}");
            assert_ne!(header[14..16], [0, 0], "{path}");
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_187_resets_animated_door_without_waiting() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        for (file, calls) in [
            (
                "q01",
                &[
                    (2008, 2055, 3),
                    (2016, 6059, 3),
                    (3001, 3107, 8),
                    (3002, 686, 8),
                ][..],
            ),
            ("q02", &[(2004, 2203, 4)][..]),
            ("q03", &[(1005, 16096, 4)][..]),
            ("q04", &[(3005, 330, 6)][..]),
            ("q06", &[(2008, 638, 78), (2008, 2682, 78)][..]),
            ("q07", &[(2002, 1942, 2), (3003, 1002, 16)][..]),
            (
                "q09",
                &[
                    (3002, 331, 47),
                    (3020, 4093, 60),
                    (3020, 4141, 60),
                    (3020, 4446, 60),
                ][..],
            ),
        ] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                &format!("/scene/sce/Sce/{file}.sce"),
            ));
            for &(procedure, offset, id) in calls {
                let mut context = SceProcContext::new_from_id(sce.clone(), procedure);
                context.program_counter = offset;
                let command = context.decode_next_cmd(true).unwrap();
                assert_eq!(
                    command.debug(),
                    SceCommandResetAnimatedDoor(ScalarOperand::Literal(id)).debug()
                );
                assert_eq!(context.program_counter, offset + 8);
                assert!(!command.blocks_script());
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_192_arms_wolf_form_before_p55_battle() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/m05.sce"));
        let mut context = SceProcContext::new_from_id(sce.clone(), 2001);
        context.program_counter = 3318;
        let command = context.decode_next_cmd(true).unwrap();
        assert_eq!(command.debug(), SceCommandCombatStartWolfForm.debug());
        assert!(!command.blocks_script());
        assert_eq!(context.program_counter, 3322);
        let battle = &sce.procs[&2001].inst[3322..3356];
        assert_eq!(
            battle,
            [
                b"\xc3\0\0\0\x04\0P55\0".as_slice(),
                &[705_i32, 0, 0, 0, 0, 0]
                    .map(i32::to_le_bytes)
                    .as_flattened(),
            ]
            .concat()
        );
        let battle = context.decode_next_cmd(true).unwrap();
        assert_eq!(
            battle.debug(),
            SceCommandCombatBoss::with_music(
                [0, 0, 0, 0, 0, 705].map(ScalarOperand::Literal),
                "P55".into()
            )
            .debug()
        );
        assert!(battle.blocks_script());
        assert_eq!(context.program_counter, 3356);
    }

    #[test]
    fn pal3a_battle_opening_flags_consume_literal_and_reference_widths() {
        for opcode in [176_u16, 177] {
            for value in [ScalarOperand::Literal(-7), ScalarOperand::Variable(-32767)] {
                let mut inst = Vec::from(opcode.to_le_bytes());
                match value {
                    ScalarOperand::Literal(value) => {
                        inst.extend(0_u16.to_le_bytes());
                        inst.extend(value.to_le_bytes());
                    }
                    ScalarOperand::Variable(var) => {
                        inst.extend(1_u16.to_le_bytes());
                        inst.extend(var.to_le_bytes());
                    }
                }
                let end = inst.len();
                inst.extend([196, 0, 0, 0]);
                let sce = Rc::new(SceFile {
                    proc_num: 1,
                    proc_headers: vec![SceProcHeader {
                        id: 1,
                        offset: 0,
                        name: "test".into(),
                    }],
                    procs: HashMap::from([(
                        1,
                        SceProc {
                            id: 1,
                            name: "test".into(),
                            local_vars: vec![],
                            inst,
                        },
                    )]),
                });
                let mut context = SceProcContext::new_from_id(sce, 1);
                let command = context.decode_next_cmd(true).unwrap();
                let expected = SceCommandBattleRequestFlag {
                    second: opcode == 177,
                    value,
                };
                assert_eq!(command.debug(), expected.debug());
                assert_eq!(context.program_counter, end);
                let command = context.decode_next_cmd(true).unwrap();
                assert_eq!(command.debug(), SceCommandCombatStartPeachBeastForm.debug());
                assert_eq!(context.program_counter, end + 4);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_battle_opening_flags_and_peach_beast_decode() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        for (file, offset, second) in [("m05", 7327, false), ("m17", 2021, true)] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                &format!("/scene/sce/Sce/{file}.sce"),
            ));
            let mut context = SceProcContext::new_from_id(sce, 2001);
            context.program_counter = offset;
            let command = context.decode_next_cmd(true).unwrap();
            assert_eq!(
                command.debug(),
                SceCommandBattleRequestFlag {
                    second,
                    value: ScalarOperand::Literal(1)
                }
                .debug(),
            );
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, offset + 8);
        }
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/m17.sce"));
        let mut context = SceProcContext::new_from_id(sce, 2001);
        context.program_counter = 2386;
        let command = context.decode_next_cmd(true).unwrap();
        assert_eq!(command.debug(), SceCommandCombatStartPeachBeastForm.debug());
        assert!(!command.blocks_script());
        assert_eq!(context.program_counter, 2390);
        let battle = context.decode_next_cmd(true).unwrap();
        assert_eq!(
            battle.debug(),
            SceCommandCombatBoss::with_music(
                [0, 0, 0, 0, 0, 719].map(ScalarOperand::Literal),
                "P31".into(),
            )
            .debug(),
        );
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_193_silently_removes_wen_hui() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/q04.sce"));
        let mut context = SceProcContext::new_from_id(sce, 1017);
        context.program_counter = 1493;
        let cmd = context.decode_next_cmd(true).unwrap();
        assert_eq!(
            cmd.debug(),
            SceCommandInTeamSilent::new(ScalarOperand::Literal(1), ScalarOperand::Literal(0))
                .debug()
        );
        assert!(!cmd.blocks_script());
        assert_eq!(context.program_counter, 1505);
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_195_preserves_sparse_formation_and_music() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        use mini_fs::StoreExt;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        for track in ["P30", "P31", "P32", "P33", "P54", "P55", "P56", "P57"] {
            let path = format!("/music/music/music/{track}.mp3");
            assert!(vfs.open(&path).is_ok(), "missing {path}");
        }
        for (file, procedure, offset, music, enemies) in [
            ("m16", 2001, 1282, "P57", [0, 0, 0, 717, 718, 0]),
            ("q08", 2001, 2075, "P55", [0, 0, 0, 710, 710, 711]),
            ("q09", 3005, 2682, "P30", [0, 0, 0, 7373, 7809, 0]),
        ] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                &format!("/scene/sce/Sce/{file}.sce"),
            ));
            let mut context = SceProcContext::new_from_id(sce, procedure);
            context.program_counter = offset;
            let battle = context.decode_next_cmd(true).unwrap();
            assert_eq!(
                battle.debug(),
                SceCommandCombatBoss::with_music(enemies.map(ScalarOperand::Literal), music.into())
                    .debug()
            );
            assert!(battle.blocks_script());
            assert_eq!(context.program_counter, offset + 34);
        }
    }

    #[test]
    fn pal3a_opcode_197_decodes_all_integer_operand_widths() {
        for flags in 0..4_u16 {
            let mut inst = Vec::from(197_u16.to_le_bytes());
            inst.extend(flags.to_le_bytes());
            let [value, role] =
                [(2, -17_i32, -32767_i16), (1, 0x7123_ffff, 2)].map(|(bit, literal, reference)| {
                    if flags & bit != 0 {
                        inst.extend(reference.to_le_bytes());
                        ScalarOperand::Variable(reference)
                    } else {
                        inst.extend(literal.to_le_bytes());
                        ScalarOperand::Literal(literal)
                    }
                });
            let end = inst.len();
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "test".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "test".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            let command = context.decode_next_cmd(true).unwrap();
            assert_eq!(
                command.debug(),
                SceCommandRoleInteractionFacing(value, role).debug()
            );
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, end);
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_197_sets_and_clears_lei_yuange_interaction_facing() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/q05.sce"));
        for (proc, offset, value) in [(6001, 334, 1), (6001, 454, 1), (2003, 5369, 0)] {
            let mut context = SceProcContext::new_from_id(sce.clone(), proc);
            context.program_counter = offset;
            let command = context.decode_next_cmd(true).unwrap();
            assert_eq!(
                command.debug(),
                SceCommandRoleInteractionFacing(
                    ScalarOperand::Literal(value),
                    ScalarOperand::Literal(4)
                )
                .debug(),
            );
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, offset + 12);
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_198_clears_direction_before_disabling_follow() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/m14.sce"));
        let mut context = SceProcContext::new_from_id(sce, 2007);
        context.program_counter = 34;
        let command = context.decode_next_cmd(true).unwrap();
        assert_eq!(
            command.debug(),
            SceCommandCameraControl::ClearHorizontalDirection.debug()
        );
        assert!(!command.blocks_script());
        assert_eq!(context.program_counter, 38);
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandCameraControl::Follow(false).debug()
        );
        assert_eq!(context.program_counter, 46);
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_protagonist_smoke_start_and_stop_are_nonblocking() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/q02.sce"));
        for (proc, start, stop) in [(5031, 3231, 3577), (2029, 464, 670)] {
            let mut context = SceProcContext::new_from_id(sce.clone(), proc);
            for (offset, enabled) in [(start, true), (stop, false)] {
                context.program_counter = offset;
                let command = context.decode_next_cmd(true).unwrap();
                assert_eq!(command.debug(), SceCommandProtagonistSmoke(enabled).debug());
                assert!(!command.blocks_script());
                assert_eq!(context.program_counter, offset + 4);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_216_arms_m19_carryover_before_the_two_battles() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/m19.sce"));
        for (proc, arm, second_battle) in [(2002, 5924, 12487), (2003, 5844, 12036)] {
            let mut context = SceProcContext::new_from_id(sce.clone(), proc);
            context.program_counter = arm;
            let command = context.decode_next_cmd(true).unwrap();
            assert_eq!(command.debug(), SceCommandArmM19Carryover.debug());
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, arm + 4);
            for (pc, enemy, music) in [(arm + 4, 721, "P31"), (second_battle, 722, "P33")] {
                context.program_counter = pc;
                let command = context.decode_next_cmd(true).unwrap();
                let enemies = [0, 0, 0, 0, 0, enemy].map(ScalarOperand::Literal);
                assert_eq!(
                    command.debug(),
                    SceCommandCombatBoss::with_music(enemies, music.into()).debug()
                );
                assert!(command.blocks_script());
                assert_eq!(context.program_counter, pc + 34);
            }
        }
    }

    #[test]
    fn pal3a_opcode_178_decodes_shipped_heights_and_reference_widths() {
        for (height, role) in [(40.4_f32, 14_i32), (192.5, 28), (17.8, 21)] {
            for flags in 0..4_u16 {
                let mut inst = Vec::new();
                inst.extend(178_u16.to_le_bytes());
                inst.extend(flags.to_le_bytes());
                let mut operand = |flag, literal: i32, reference: i16| {
                    if flags & flag != 0 {
                        inst.extend(reference.to_le_bytes());
                        format!("Variable({reference})")
                    } else {
                        inst.extend(literal.to_le_bytes());
                        format!("Literal({literal})")
                    }
                };
                let height_bits = operand(2, height.to_bits() as i32, 2);
                let role_bits = operand(1, role, -3);
                let len = inst.len();
                inst.extend([2, 0, 0, 0, 1, 0, 0, 0]);
                let sce = Rc::new(SceFile {
                    proc_num: 1,
                    proc_headers: vec![SceProcHeader {
                        id: 2001,
                        offset: 0,
                        name: "height".into(),
                    }],
                    procs: HashMap::from([(
                        2001,
                        SceProc {
                            id: 2001,
                            name: "height".into(),
                            local_vars: vec![],
                            inst,
                        },
                    )]),
                });
                let mut context = SceProcContext::new_from_id(sce, 2001);
                let command = context.decode_next_cmd(true).unwrap();
                assert_eq!(
                    command.debug(),
                    format!(
                        "SceCommandRoleSetHeight {{ height: {height_bits}, role: {role_bits} }}"
                    )
                );
                assert!(!command.blocks_script());
                assert_eq!(context.program_counter, len);
                assert!(context.decode_next_cmd(true).is_some());
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_178_decodes_all_role_heights() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        for (file, records) in [
            ("m16", &[(2001, 1512, 40.4_f32, 14)][..]),
            ("m13", &[(2002, 424, 192.5, 28)][..]),
            (
                "q06",
                &[
                    (2005, 1570, 17.8, 21),
                    (2006, 1566, 17.8, 21),
                    (6001, 416, 17.8, 21),
                ][..],
            ),
        ] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                &format!("/scene/sce/Sce/{file}.sce"),
            ));
            for &(procedure, offset, height, role) in records {
                let mut context = SceProcContext::new_from_id(sce.clone(), procedure);
                context.program_counter = offset;
                let command = context.decode_next_cmd(true).unwrap();
                assert_eq!(
                    command.debug(),
                    SceCommandRoleSetHeight {
                        height: ScalarOperand::Literal(height.to_bits() as i32),
                        role: ScalarOperand::Literal(role),
                    }
                    .debug()
                );
                assert_eq!(context.program_counter, offset + 12);
            }
        }
    }

    #[test]
    fn pal3a_opcode_184_consumes_all_operand_widths() {
        for flags in 0..4_u16 {
            let mut inst = Vec::from(184u16.to_le_bytes());
            inst.extend(flags.to_le_bytes());
            let [opacity, role] = [(2, 0.5_f32.to_bits() as i32, 2_i16), (1, 28, -32765)].map(
                |(bit, value, reference)| {
                    if flags & bit != 0 {
                        inst.extend(reference.to_le_bytes());
                        ScalarOperand::Variable(reference)
                    } else {
                        inst.extend(value.to_le_bytes());
                        ScalarOperand::Literal(value)
                    }
                },
            );
            let end = inst.len();
            inst.extend([2, 0, 0, 0, 1, 0, 0, 0]);
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "opacity".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "opacity".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            let command = context.decode_next_cmd(true).unwrap();
            assert_eq!(
                command.debug(),
                SceCommandNpcOpacity { opacity, role }.debug()
            );
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, end);
            assert!(context.decode_next_cmd(true).is_some());
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_184_sets_m13_npc_opacity_before_height() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/m13.sce"));
        let mut context = SceProcContext::new_from_id(sce, 2002);
        context.program_counter = 412;
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandNpcOpacity {
                opacity: ScalarOperand::Literal(0.5_f32.to_bits() as i32),
                role: ScalarOperand::Literal(28),
            }
            .debug()
        );
        assert_eq!(context.program_counter, 424);
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandRoleSetHeight {
                height: ScalarOperand::Literal(192.5_f32.to_bits() as i32),
                role: ScalarOperand::Literal(28),
            }
            .debug()
        );
    }

    #[test]
    fn pal3a_opcode_179_consumes_every_reference_layout() {
        for flags in 0..16_u16 {
            let mut inst = Vec::new();
            inst.extend(179_u16.to_le_bytes());
            inst.extend(flags.to_le_bytes());
            if flags & 8 == 0 {
                inst.extend(b"\x04\x00j05\0");
            } else {
                inst.extend(3_i16.to_le_bytes());
            }
            let args =
                [(4, 140_i32, -2_i16), (2, 365, 4), (1, 33, -5)].map(|(bit, value, reference)| {
                    if flags & bit == 0 {
                        inst.extend(value.to_le_bytes());
                        ScalarOperand::Literal(value)
                    } else {
                        inst.extend(reference.to_le_bytes());
                        ScalarOperand::Variable(reference)
                    }
                });
            let end = inst.len();
            inst.extend([2, 0, 0, 0, 1, 0, 0, 0]);
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 2001,
                    offset: 0,
                    name: "route".into(),
                }],
                procs: HashMap::from([(
                    2001,
                    SceProc {
                        id: 2001,
                        name: "route".into(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 2001);
            let command = context.decode_next_cmd(true).unwrap();
            let expected = if flags & 8 == 0 {
                SceCommandRolePathWithClip::new("j05".into(), args).debug()
            } else {
                SceCommandNop::new().debug()
            };
            assert_eq!(command.debug(), expected);
            assert_eq!(context.program_counter, end);
            assert!(context.decode_next_cmd(true).is_some());
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_179_decodes_named_routes() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        for (file, procedure, offset, clip, x, z, role) in [
            ("q10", 2002, 5645, "j05", 365, 140, 33),
            ("q10", 2003, 3480, "j05", 375, 146, 33),
            ("q06", 2011, 4105, "j05", 195, 194, 24),
            ("m15", 2002, 2977, "j06", 23, 166, 17),
        ] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                &format!("/scene/sce/Sce/{file}.sce"),
            ));
            let mut context = SceProcContext::new_from_id(sce, procedure);
            context.program_counter = offset;
            let command = context.decode_next_cmd(true).unwrap();
            assert_eq!(
                command.debug(),
                SceCommandRolePathWithClip::new(
                    clip.into(),
                    [z, x, role].map(ScalarOperand::Literal)
                )
                .debug()
            );
            assert_eq!(context.program_counter, offset + 22);
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_181_decodes_all_camera_directions() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        for (file, procedure, offset, points) in [
            ("m01", 1404, 32, [702.7_f32, -588.62, 806.15, -586.85]),
            ("m14", 1006, 7461, [27.63, 96.32, 27.41, -96.75]),
            ("m14", 6002, 186, [27.63, 96.32, 27.41, -96.75]),
        ] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                &format!("/scene/sce/Sce/{file}.sce"),
            ));
            let mut context = SceProcContext::new_from_id(sce, procedure);
            context.program_counter = offset;
            assert_eq!(
                context.decode_next_cmd(true).unwrap().debug(),
                SceCommandCameraDirection(
                    points.map(|v| ScalarOperand::Literal(v.to_bits() as i32))
                )
                .debug()
            );
            assert_eq!(context.program_counter, offset + 20);
        }
    }

    #[test]
    fn pal3a_opcode_182_writes_only_integer_destinations_and_persists_casts() {
        use crate::openpal3::{
            loaders::sce_loader::SceLocalVar, states::persistent_state::PersistentState,
        };
        use ScalarOperand::{Literal, Variable};

        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1,
                offset: 0,
                name: String::new(),
            }],
            procs: HashMap::from([(
                1,
                SceProc {
                    id: 1,
                    name: String::new(),
                    local_vars: [1, 2]
                        .map(|unknown| SceLocalVar {
                            unknown,
                            unknown_vec: 7i32.to_le_bytes().to_vec(),
                        })
                        .into(),
                    inst: vec![182, 0, 0, 0, 0, 0, 0, 0, 182, 0, 1, 0, 1, 128],
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 1);
        for (end, destination) in [(8, Literal(0)), (14, Variable(-32767))] {
            let cmd = context.decode_next_cmd(true).unwrap();
            assert_eq!(cmd.debug(), SceCommandGetNimbusCasts(destination).debug());
            assert!(!cmd.blocks_script());
            assert_eq!(context.program_counter, end);
        }

        let mut save = serde_json::to_value(PersistentState::new("OpenPAL3A".into())).unwrap();
        save.as_object_mut().unwrap().remove("nimbus_casts");
        let mut persistent: PersistentState = serde_json::from_value(save).unwrap();
        assert_eq!(persistent.nimbus_casts(), 0);
        persistent.record_nimbus_casts(359);
        let mut persistent: PersistentState =
            serde_json::from_value(serde_json::to_value(persistent).unwrap()).unwrap();
        persistent.record_nimbus_casts(1);
        for destination in [Variable(1), Variable(2), Literal(0)] {
            SceCommandGetNimbusCasts(destination).apply(Some(&mut context), &mut persistent);
            assert_eq!(context.get_local(0), Some(7));
            assert_eq!(context.get_local(1), Some(7));
            assert_eq!(context.get_local(2), None);
        }
        SceCommandGetNimbusCasts(Variable(0)).apply(Some(&mut context), &mut persistent);
        SceCommandGetNimbusCasts(Variable(-32767)).apply(None, &mut persistent);
        assert_eq!(context.get_local(0), Some(360));
        assert_eq!(persistent.get_global(-32767), Some(360));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_182_branches_at_360_nimbus_casts() {
        use crate::openpal3::{
            loaders::sce_loader::sce_load_from_file, states::persistent_state::PersistentState,
        };
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/m19.sce"));
        let mut context = SceProcContext::new_from_id(sce, 2002);
        context.program_counter = 14591;
        let command = SceCommandGetNimbusCasts(ScalarOperand::Variable(0));
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            command.debug()
        );
        assert_eq!(context.program_counter, 14597);
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandFop::new(0).debug()
        );
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            "SceCommandNativeCmp { opcode: 10, lhs: Variable(0), rhs: Literal(360) }"
        );
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            "SceCommandTestGoto { addr: 14639 }"
        );
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandCall::new(2004).debug()
        );
        context.program_counter = 14639;
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandCall::new(2005).debug()
        );
        let mut persistent = PersistentState::new("OpenPAL3A".into());
        persistent.record_nimbus_casts(360);
        command.apply(Some(&mut context), &mut persistent);
        assert_eq!(context.get_local(0), Some(360));
    }

    #[test]
    fn pal3a_opcode_174_consumes_float_and_integer_references() {
        let mut inst = Vec::new();
        inst.extend(174u16.to_le_bytes());
        inst.extend(0x29u16.to_le_bytes());
        inst.extend(2i16.to_le_bytes());
        inst.extend(1i32.to_le_bytes());
        inst.extend((-3i16).to_le_bytes());
        inst.extend(688f32.to_le_bytes());
        inst.extend((-26f32).to_le_bytes());
        inst.extend(4i16.to_le_bytes());
        let len = inst.len();
        inst.extend([2, 0, 0, 0, 1, 0, 0, 0]);
        let mut context = SceProcContext::new_from_id(
            Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: String::new(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: String::new(),
                        local_vars: vec![],
                        inst,
                    },
                )]),
            }),
            1,
        );
        use ScalarOperand::{Literal, Variable};
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            SceCommandCameraWagAndZoom([
                Variable(2),
                Literal(1),
                Variable(-3),
                Literal(688f32.to_bits() as i32),
                Literal((-26f32).to_bits() as i32),
                Variable(4),
            ])
            .debug()
        );
        assert_eq!(context.program_counter, len);
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            "SceCommandScriptRunMode { mode: Literal(1) }"
        );
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcodes_174_and_175_decode_blocking_and_detached_camera_moves() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        for (opcode, map, proc, offset, args) in [
            (
                174u16,
                "q09",
                1041,
                717,
                [0, 1, 1099169792, 1143734272, -1043212534, 1110609756],
            ),
            (
                174,
                "q02",
                2010,
                126,
                [1, 1, 1085276160, 1145307136, -1048041226, 1099720294],
            ),
            (
                174,
                "q04",
                3011,
                2537,
                [0, 0, 1100742656, 1141374976, -1040963338, -1053714022],
            ),
            (
                175,
                "q09",
                1021,
                657,
                [0, 1, 1094293914, 1145700352, -1040048456, -1039075901],
            ),
            (
                175,
                "q09",
                3006,
                4222,
                [1, 1, 1084227584, 1141374976, -1041356554, 1111608525],
            ),
        ] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                format!("/scene/sce/Sce/{map}.sce"),
            ));
            assert_eq!(
                sce.procs[&proc].inst[offset..offset + 2],
                opcode.to_le_bytes()
            );
            let mut context = SceProcContext::new_from_id(sce, proc);
            context.program_counter = offset;
            let command = context.decode_next_cmd(true).unwrap();
            assert_eq!(
                command.debug(),
                SceCommandCameraWagAndZoom(args.map(ScalarOperand::Literal)).debug()
            );
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, offset + 28);
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_167_decodes_all_q02_lightning_calls() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/q02.sce"));
        let mut reference = Vec::new();
        for (proc, offset) in [(6007, 138), (6018, 114), (6024, 16), (6025, 16), (6026, 16)] {
            let mut context = SceProcContext::new_from_id(sce.clone(), proc);
            context.program_counter = offset;
            for index in 0..20 {
                let command = context.decode_next_cmd(true).unwrap();
                let decoded = command.debug();
                assert!(decoded.starts_with("SceCommandSkyEffect"));
                assert!(!command.blocks_script());
                if proc == 6007 {
                    reference.push(decoded);
                } else {
                    assert_eq!(decoded, reference[index]);
                }
                assert_eq!(context.program_counter, offset + (index + 1) * 39);
            }
        }
        assert_eq!(
            reference[0],
            "SceCommandSkyEffect { args: [Literal(1065353216), Literal(1086324736), Literal(1101004800), Literal(1077936128), Literal(-986775552), Literal(-991887360), Literal(1)], name: \"L1_8\" }"
        );
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_166_decodes_q02_weapon_action() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/sce/Sce/q02.sce"));
        let mut context = SceProcContext::new_from_id(sce, 2027);
        context.program_counter = 2911;
        let command = context.decode_next_cmd(true).unwrap();
        assert_eq!(
            command.debug(),
            "SceCommandRoleWeaponAction { repeat: Literal(2), role: Literal(0), native: RoleActionWait { attached: false } }"
        );
        assert_eq!(context.program_counter, 2923);
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            "SceCommandScriptRunMode { mode: Literal(1) }"
        );
        assert_eq!(context.program_counter, 2931);
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_164_decodes_paper_spirit_calls() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        for (map, proc, offset, mode, slot) in [
            ("m06", 3002, 2459, 0, 2),
            ("m11", 2001, 7737, 1, 2),
            ("m12", 2001, 1768, 1, 2),
            ("q02", 1088, 1230, 1, 0),
            ("q02", 2019, 370, 1, 0),
            ("q02", 2027, 992, 1, 1),
            ("q02", 2038, 4397, 0, 3),
            ("q03", 1005, 15533, 1, 1),
            ("q03", 2004, 958, 1, 1),
            ("q05", 2003, 1294, 0, 0),
            ("q05", 3005, 361, 0, 2),
            ("q10", 1027, 4988, 0, 2),
            ("q10", 1401, 5979, 1, 0),
        ] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                format!("/scene/sce/Sce/{map}.sce"),
            ));
            let mut context = SceProcContext::new_from_id(sce, proc);
            context.program_counter = offset;
            let command = context.decode_next_cmd(true).unwrap();
            assert_eq!(
                command.debug(),
                format!("SceCommandPaperSpirit {{ mode: Literal({mode}), slot: Literal({slot}) }}")
            );
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, offset + 12);
        }
    }

    #[test]
    fn pal3a_opcode_163_only_writes_a_matching_saved_status() {
        use crate::openpal3::{scene::MechanismState, states::persistent_state::PersistentState};

        let mut local = SceProcContext::new_from_id(
            Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "other_module".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "other_module".into(),
                        local_vars: vec![],
                        inst: vec![],
                    },
                )]),
            }),
            1,
        );
        let mut persistent = PersistentState::new("OpenPAL3A".into());
        let mut missing_status: MechanismState = serde_json::from_value(serde_json::json!({
            "remaining": 1, "switched": 7, "height": 0.0, "raised": false
        }))
        .unwrap();
        let old_or_wrong_type = missing_status.clone();
        missing_status.pal3a_saved_object_status = Some(0xfe);
        persistent.set_mechanism_states(
            "Q02",
            "qn08",
            HashMap::from([(4, missing_status), (5, old_or_wrong_type)]),
        );
        local.set_local(0, -7);
        for (map, id) in [("other_module", 4), ("q02", 5), ("q02", 6), ("q02", 260)] {
            SceCommandGetSavedObjectStatus {
                destination: 0,
                object: ScalarOperand::Literal(id),
                sub_scene: "QN08".into(),
            }
            .apply(map, &mut local, &mut persistent);
            assert_eq!(local.get_local(0), Some(-7));
        }
        let mut command = SceCommandGetSavedObjectStatus {
            destination: 0,
            object: ScalarOperand::Variable(-2),
            sub_scene: "QN08".into(),
        };
        persistent.set_global(-2, 4);
        command.apply("q02", &mut local, &mut persistent);
        assert_eq!(local.get_local(0), Some(254));
        command.destination = -3;
        command.object = ScalarOperand::Variable(1);
        local.set_local(1, 4);
        command.apply("q02", &mut local, &mut persistent);
        assert_eq!(persistent.get_global(-3), Some(254));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_163_reads_named_pickups() {
        use crate::openpal3::loaders::{
            sce_loader::sce_load_from_file, scn_loader::scn_load_from_file,
        };
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        for (scene, proc, calls) in [
            ("m02", 6001, &[(0, 14, 0, 23, "1")][..]),
            (
                "q02",
                6032,
                &[(0, 18, 0, 3, "qn08y"), (18, 35, 1, 4, "qn08")][..],
            ),
            (
                "q02",
                6033,
                &[(0, 18, 0, 3, "qn08y"), (18, 35, 1, 4, "qn08")][..],
            ),
        ] {
            let sce = Rc::new(sce_load_from_file(
                &vfs,
                format!("/scene/sce/Sce/{scene}.sce"),
            ));
            let mut context = SceProcContext::new_from_id(sce, proc);
            for &(start, end, destination, id, sub_scene) in calls {
                assert_eq!(context.program_counter, start);
                let command = context.decode_next_cmd(true).unwrap();
                assert_eq!(
                    command.debug(),
                    format!(
                        "SceCommandGetSavedObjectStatus {{ destination: {destination}, object: Literal({id}), sub_scene: {sub_scene:?} }}"
                    ),
                );
                assert!(!command.blocks_script());
                assert_eq!(context.program_counter, end);

                let scn = scn_load_from_file(
                    &vfs,
                    format!("/scene/scn/Scn/{scene}/{scene}_{sub_scene}.scn"),
                    crate::GameType::PAL3A,
                );
                assert!(
                    scn.nodes
                        .iter()
                        .any(|node| node.index == id && node.node_type == 41)
                );
            }
            assert_eq!(
                context.decode_next_cmd(true).unwrap().debug(),
                "SceCommandFop { action: SetOperator(0) }"
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_opcode_101_supplies_q01_hockshop_grade_branches() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/Q01/Q01.sce"));
        for proc in [241, 349, 350, 369, 1297] {
            let mut context = SceProcContext::new_from_id(sce.clone(), proc);
            let command = context.decode_next_cmd(false).unwrap();
            assert_eq!(command.debug(), "SceCommandGetHockShopGrade(0)", "{proc}");
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, 6);
            assert!(context.decode_next_cmd(false).is_some());
            assert_eq!(context.program_counter, 14);
            let grade = if proc == 369 { 4 } else { 0 };
            assert_eq!(
                context.decode_next_cmd(false).unwrap().debug(),
                format!(
                    "SceCommandNativeCmp {{ opcode: 8, lhs: Variable(0), rhs: Literal({grade}) }}"
                )
            );
            assert_eq!(context.program_counter, 24);
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_opcode_120_supplies_q01_hockshop_strategy_branches() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/Q01/Q01.sce"));
        for (proc, offset) in [(1294, 1068), (1295, 1076), (1306, 870)] {
            assert_eq!(
                &sce.procs[&proc].inst[offset..offset + 6],
                &[120, 0, 1, 0, 4, 0]
            );
            let mut context = SceProcContext::new_from_id(sce.clone(), proc);
            context.program_counter = offset;
            let command = context.decode_next_cmd(false).unwrap();
            assert_eq!(
                command.debug(),
                "SceCommandGetHockShopSetting(Strategy, 4)",
                "{proc}"
            );
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, offset + 6);
            assert!(context.decode_next_cmd(false).is_some());
            assert_eq!(context.program_counter, offset + 14);
            assert_eq!(
                context.decode_next_cmd(false).unwrap().debug(),
                "SceCommandNativeCmp { opcode: 8, lhs: Variable(4), rhs: Literal(0) }"
            );
            assert_eq!(context.program_counter, offset + 24);
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_opcode_121_supplies_q01_hockshop_period_branches() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/Q01/Q01.sce"));
        for proc in [1291, 1292, 1293, 1294, 1295, 1306] {
            assert_eq!(&sce.procs[&proc].inst[36..42], &[121, 0, 1, 0, 1, 0]);
            let mut context = SceProcContext::new_from_id(sce.clone(), proc);
            while context.program_counter < 36 {
                assert!(context.decode_next_cmd(false).is_some());
            }
            assert_eq!(context.program_counter, 36);
            let command = context.decode_next_cmd(false).unwrap();
            assert_eq!(
                command.debug(),
                "SceCommandGetHockShopSetting(Period, 1)",
                "{proc}"
            );
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, 42);
            assert!(context.decode_next_cmd(false).is_some());
            assert_eq!(context.program_counter, 50);
            assert_eq!(
                context.decode_next_cmd(false).unwrap().debug(),
                "SceCommandNativeCmp { opcode: 8, lhs: Variable(1), rhs: Literal(0) }"
            );
            assert_eq!(context.program_counter, 60);
        }
    }

    fn assert_q01_hockshop_setting_branches(
        opcode: u8,
        variable: u8,
        command: &str,
        calls: &[(u32, usize)],
    ) {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/Q01/Q01.sce"));
        for &(proc, offset) in calls {
            assert_eq!(
                &sce.procs[&proc].inst[offset..offset + 6],
                &[opcode, 0, 1, 0, variable, 0]
            );
            let mut context = SceProcContext::new_from_id(sce.clone(), proc);
            while context.program_counter < offset {
                assert!(context.decode_next_cmd(false).is_some());
            }
            assert_eq!(context.program_counter, offset);
            let decoded = context.decode_next_cmd(false).unwrap();
            assert_eq!(decoded.debug(), command, "{proc}");
            assert!(!decoded.blocks_script());
            assert_eq!(context.program_counter, offset + 6);
            assert!(context.decode_next_cmd(false).is_some());
            assert_eq!(context.program_counter, offset + 14);
            assert_eq!(
                context.decode_next_cmd(false).unwrap().debug(),
                format!(
                    "SceCommandNativeCmp {{ opcode: 8, lhs: Variable({variable}), rhs: Literal(0) }}"
                )
            );
            assert_eq!(context.program_counter, offset + 24);
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_opcode_122_supplies_q01_hockshop_interest_branches() {
        assert_q01_hockshop_setting_branches(
            122,
            2,
            "SceCommandGetHockShopSetting(Interest, 2)",
            &[
                (1291, 336),
                (1292, 418),
                (1293, 398),
                (1294, 358),
                (1295, 380),
                (1306, 328),
            ],
        );
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_opcode_123_supplies_q01_hockshop_redemption_branches() {
        assert_q01_hockshop_setting_branches(
            123,
            3,
            "SceCommandGetHockShopSetting(Redemption, 3)",
            &[
                (1291, 664),
                (1292, 746),
                (1293, 766),
                (1294, 722),
                (1295, 718),
                (1306, 600),
            ],
        );
    }

    #[test]
    fn hockshop_query_opcodes_decode_literal_and_global_destination() {
        for (opcode, expected) in [
            (101, "SceCommandGetHockShopGrade(-32767)"),
            (120, "SceCommandGetHockShopSetting(Strategy, -32767)"),
            (121, "SceCommandGetHockShopSetting(Period, -32767)"),
            (122, "SceCommandGetHockShopSetting(Interest, -32767)"),
            (123, "SceCommandGetHockShopSetting(Redemption, -32767)"),
        ] {
            let sce = Rc::new(SceFile {
                proc_num: 1,
                proc_headers: vec![SceProcHeader {
                    id: 1,
                    offset: 0,
                    name: "test".into(),
                }],
                procs: HashMap::from([(
                    1,
                    SceProc {
                        id: 1,
                        name: "test".into(),
                        local_vars: vec![],
                        inst: vec![opcode, 0, 0, 0, 0, 0, 0, 0, opcode, 0, 1, 0, 1, 128],
                    },
                )]),
            });
            let mut context = SceProcContext::new_from_id(sce, 1);
            assert_eq!(
                context.decode_next_cmd(false).unwrap().debug(),
                "SceCommandNop"
            );
            assert_eq!(context.program_counter, 8);
            assert_eq!(context.decode_next_cmd(false).unwrap().debug(), expected);
            assert!(context.proc_completed());
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_opcode_53_supplies_q16_favor_branch() {
        use crate::openpal3::loaders::{
            sce_loader::sce_load_from_file, scn_loader::scn_load_from_file,
        };
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let scene = scn_load_from_file(&vfs, "/scene/Q16/n08b.scn", crate::GameType::PAL3);
        assert!(scene.nodes.iter().any(|node| {
            node.sce_proc_id == 124
                && node.active != 0
                && node.node_type == 0
                && node.nav_trigger_coord_min == (24, 11)
                && node.nav_trigger_coord_max == (26, 14)
        }));

        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/Q16/Q16.sce"));
        let mut context = SceProcContext::new_from_id(sce, 124);
        context.program_counter = 352;
        let command = context.decode_next_cmd(false).unwrap();
        assert_eq!(
            command.debug(),
            "SceCommandGetLeastFavorite { variable: 0 }"
        );
        assert!(!command.blocks_script());
        assert_eq!(context.program_counter, 358);
        assert!(context.decode_next_cmd(false).is_some());
        assert_eq!(context.program_counter, 366);
        assert_eq!(
            context.decode_next_cmd(false).unwrap().debug(),
            "SceCommandNativeCmp { opcode: 8, lhs: Variable(0), rhs: Literal(5) }"
        );
        assert_eq!(context.program_counter, 376);
        assert_eq!(
            context.decode_next_cmd(false).unwrap().debug(),
            "SceCommandTestGoto { addr: 693 }"
        );
        assert_eq!(context.program_counter, 384);
    }

    #[test]
    fn opcode_53_literal_does_not_create_a_variable_destination() {
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1,
                offset: 0,
                name: "test".into(),
            }],
            procs: HashMap::from([(
                1,
                SceProc {
                    id: 1,
                    name: "test".into(),
                    local_vars: vec![],
                    inst: vec![53, 0, 0, 0, 255, 255, 255, 255, 53, 0, 1, 0, 1, 128],
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 1);
        assert_eq!(
            context.decode_next_cmd(false).unwrap().debug(),
            "SceCommandNop"
        );
        assert_eq!(context.program_counter, 8);
        assert_eq!(
            context.decode_next_cmd(false).unwrap().debug(),
            "SceCommandGetLeastFavorite { variable: -32767 }"
        );
        assert!(context.proc_completed());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_opcode_41_sets_q12_role_zero_hp_and_mp() {
        use crate::openpal3::loaders::{
            sce_loader::sce_load_from_file, scn_loader::scn_load_from_file,
        };
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(sce_load_from_file(&vfs, "/scene/Q12/Q12.sce"));
        let scn = scn_load_from_file(&vfs, "/scene/Q12/Q12.scn", crate::GameType::PAL3);
        assert!(scn.nodes.iter().any(|node| {
            node.sce_proc_id == 1302
                && node.active != 0
                && node.node_type == 0
                && (node.nav_trigger_coord_min != (0, 0) || node.nav_trigger_coord_max != (0, 0))
        }));

        for start in [7096, 7421] {
            let mut context = SceProcContext::new_from_id(sce.clone(), 1302);
            context.program_counter = start;
            for (index, attribute) in [0, 2].into_iter().enumerate() {
                let command = context.decode_next_cmd(false).unwrap();
                assert_eq!(
                    command.debug(),
                    format!(
                        "SceCommandSetRoleResource {{ role: Literal(0), attribute: Literal({attribute}), value: Literal(1) }}"
                    )
                );
                assert!(!command.blocks_script());
                assert_eq!(context.program_counter, start + (index + 1) * 16);
            }
            assert_eq!(
                context.decode_next_cmd(false).unwrap().debug(),
                "SceCommandFullRoleAtt { role_id: 0, attribute: 1 }"
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_opcode_157_decodes_both_q12_notice_sequences() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(crate::openpal3::loaders::sce_loader::sce_load_from_file(
            &vfs,
            "/scene/Q12/Q12.sce",
        ));
        for (start, next_pcs, next_command) in [
            (7180, [7200, 7220, 7241], "SceCommandScriptRunMode"),
            (7465, [7485, 7505, 7526], "SceCommandRolePathTo"),
        ] {
            let mut context = SceProcContext::new_from_id(sce.clone(), 1302);
            context.program_counter = start;
            for (text, next_pc) in ["景天精减少到1", "景天神减少到1", "景天气回复满值"]
                .into_iter()
                .zip(next_pcs)
            {
                let command = context.decode_next_cmd(false).unwrap();
                assert_eq!(
                    command.debug(),
                    format!("SceCommandFieldNotice {{ text: {text:?} }}")
                );
                assert!(!command.blocks_script());
                assert_eq!(context.program_counter, next_pc);
            }
            assert!(
                context
                    .decode_next_cmd(false)
                    .unwrap()
                    .debug()
                    .starts_with(next_command)
            );
        }
    }

    #[test]
    fn opcode_41_decodes_mixed_operands_in_retail_wire_order() {
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1,
                offset: 0,
                name: "test".into(),
            }],
            procs: HashMap::from([(
                1,
                SceProc {
                    id: 1,
                    name: "test".into(),
                    local_vars: vec![],
                    inst: vec![41, 0, 5, 0, 3, 128, 2, 0, 0, 0, 7, 0],
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 1);
        assert_eq!(
            context.decode_next_cmd(false).unwrap().debug(),
            "SceCommandSetRoleResource { role: Variable(7), attribute: Literal(2), value: Variable(-32765) }"
        );
        assert!(context.proc_completed());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_opcode_14_increments_island_puzzle_counters() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        for (path, var) in [
            ("/scene/m11/m11.sce", -32722),
            ("/scene/M16/m11.sce", -32722),
            ("/scene/M23/m11.sce", -32722),
            ("/scene/M23/m23.sce", -32720),
        ] {
            let sce = Rc::new(sce_load_from_file(&vfs, path));
            let mut context = SceProcContext::new_from_id(sce, 500);
            for next_pc in [8, 18, 26] {
                assert!(context.decode_next_cmd(false).is_some(), "{path}");
                assert_eq!(context.program_counter, next_pc, "{path}");
            }
            let command = context.decode_next_cmd(false).unwrap();
            assert_eq!(
                command.debug(),
                format!("SceCommandAdd {{ var: {var}, source: Literal(1) }}"),
                "{path}",
            );
            assert!(!command.blocks_script());
            assert_eq!(context.program_counter, 36, "{path}");
            assert!(
                context
                    .decode_next_cmd(false)
                    .unwrap()
                    .debug()
                    .starts_with("SceCommandGoto")
            );
            assert_eq!(context.program_counter, 44, "{path}");
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_journal_opcodes_decode_consecutive_literal_tasks() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let sce = Rc::new(crate::openpal3::loaders::sce_loader::sce_load_from_file(
            &vfs,
            "/scene/sce/Sce/m14.sce",
        ));
        let mut context = SceProcContext::new_from_id(sce, 1006);
        context.program_counter = 7489;
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            "SceCommandPal3aTask { id: \"152\", finish: false }"
        );
        assert_eq!(context.program_counter, 7499);
        assert_eq!(
            context.decode_next_cmd(true).unwrap().debug(),
            "SceCommandPal3aTask { id: \"151\", finish: true }"
        );
        assert_eq!(context.program_counter, 7509);
    }

    #[test]
    fn combat_commands_decode_all_six_slots_and_mark_story_handoff_as_blocking() {
        let mut inst = vec![];
        for (opcode, arguments) in [
            (82i16, vec![-7i32]),
            (83, vec![]),
            (131, vec![]),
            (80, vec![706, 0, 703, 0, 701, 0]),
            (48, vec![25]),
        ] {
            inst.extend_from_slice(&opcode.to_le_bytes());
            inst.extend_from_slice(&0i16.to_le_bytes());
            for value in arguments {
                inst.extend_from_slice(&value.to_le_bytes());
            }
        }
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 500,
                offset: 0,
                name: "combat-test".into(),
            }],
            procs: HashMap::from([(
                500,
                SceProc {
                    id: 500,
                    name: "combat-test".into(),
                    local_vars: vec![],
                    inst,
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 500);
        for expected in [
            "SceCommandCombatSetting(MaxRounds(-7))",
            "SceCommandCombatSetting(MustFail)",
            "SceCommandCombatSetting(NotGameOver)",
        ] {
            assert_eq!(context.get_next_cmd().unwrap().debug(), expected);
        }
        let boss = context.get_next_cmd().unwrap();
        assert_eq!(
            boss.debug(),
            "SceCommandCombatBoss { enemies: [Literal(0), Literal(701), Literal(0), Literal(703), Literal(0), Literal(706)], music: None, waiting: false, error: None }"
        );
        assert!(boss.blocks_script());
        assert!(!boss.loads_scene());
        let loader =
            Box::new(SceCommandLoadScene::new("q01".into(), "x".into())) as Box<dyn SceCommand>;
        assert!(loader.blocks_script());
        assert!(loader.loads_scene());
        let row = SceCommandEntryRow::new(0, 1000);
        assert!(!row.blocks_script());
        assert!(!row.loads_scene());
        assert_eq!(
            context.get_next_cmd().unwrap().debug(),
            "SceCommandAddMoney { amount: 25 }"
        );
        assert!(context.get_next_cmd().is_none());
    }

    #[test]
    fn gameplay_commands_decode_reversed_arguments_and_variable_widths() {
        let mut inst = vec![];
        for value in [42u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&(-7i32).to_le_bytes());
        for value in [202u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&(-7i32).to_le_bytes());
        inst.extend_from_slice(&4i32.to_le_bytes());
        for value in [137u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&4i32.to_le_bytes());
        for value in [51u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&4101i32.to_le_bytes());
        inst.extend_from_slice(&0i32.to_le_bytes());
        for value in [72u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&12i32.to_le_bytes());
        inst.extend_from_slice(&(-1i32).to_le_bytes());
        for value in [48u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&(-25i32).to_le_bytes());
        for value in [49u16, 1] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&(-10i16).to_le_bytes());
        for value in [54u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&2i32.to_le_bytes());
        inst.extend_from_slice(&6i32.to_le_bytes());
        for value in [145u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&(-2i32).to_le_bytes());
        inst.extend_from_slice(&1i32.to_le_bytes());
        for value in [153u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        for value in [43u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&(-2i32).to_le_bytes());
        inst.extend_from_slice(&1i32.to_le_bytes());
        for value in [46u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&3i32.to_le_bytes());
        inst.extend_from_slice(&6123i32.to_le_bytes());
        for value in [47u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&6123i32.to_le_bytes());
        for value in [78u16, 0] {
            inst.extend_from_slice(&value.to_le_bytes());
        }
        inst.extend_from_slice(&6123i32.to_le_bytes());
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 500,
                offset: 0,
                name: "test".into(),
            }],
            procs: HashMap::from([(
                500,
                SceProc {
                    id: 500,
                    name: "test".into(),
                    local_vars: vec![],
                    inst,
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 500);
        for expected in [
            "SceCommandLkGhost { ghost: -7, error: None }",
            "SceCommandInTeam { role_id: 4, enabled: -7 }",
            "SceCommandIfInTeam { role_id: 4 }",
            "SceCommandAddSkill { role_id: 0, skill_id: 4101 }",
            "SceCommandRoleEmote { role: -1, id: 12, waiting: true }",
            "SceCommandAddMoney { amount: -25 }",
            "SceCommandGetMoney { var: -10 }",
            "SceCommandFullRoleAtt { role_id: 6, attribute: 2 }",
            "SceCommandAverageLv { role_id: 1, offset: -2 }",
            "SceCommandFullTeamAtt",
            "SceCommandFavorAdd { role_id: 1, amount: -2 }",
            "SceCommandAddItem { item_id: 6123, count: 3 }",
            "SceCommandRemoveItem { item_id: 6123 }",
            "SceCommandHaveItem { item_id: 6123 }",
        ] {
            assert_eq!(context.get_next_cmd().unwrap().debug(), expected);
        }
        assert!(context.get_next_cmd().is_none());
    }
}

#[cfg(test)]
mod mechanism_tests {
    use super::*;
    use crate::openpal3::loaders::sce_loader::{SceProc, SceProcHeader};

    #[test]
    fn trigger_and_get_switch_decode_reversed_arguments_without_losing_alignment() {
        let mut inst = vec![];
        inst.extend_from_slice(&124u16.to_le_bytes());
        inst.extend_from_slice(&0u16.to_le_bytes());
        inst.extend_from_slice(&8i32.to_le_bytes());
        inst.extend_from_slice(&126u16.to_le_bytes());
        inst.extend_from_slice(&4u16.to_le_bytes());
        inst.extend_from_slice(&3i16.to_le_bytes());
        inst.extend_from_slice(&9i32.to_le_bytes());
        inst.extend_from_slice(&3u16.to_le_bytes());
        inst.extend_from_slice(b"D1\0");
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 500,
                offset: 0,
                name: "test".into(),
            }],
            procs: HashMap::from([(
                500,
                SceProc {
                    id: 500,
                    name: "test".into(),
                    local_vars: vec![],
                    inst,
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 500);
        assert_eq!(
            context.get_next_cmd().unwrap().debug(),
            "SceCommandTrigger { id: 8 }"
        );
        assert_eq!(
            context.get_next_cmd().unwrap().debug(),
            "SceCommandGetSwitch { sub_scene: \"D1\", id: 9, var: 3 }"
        );
        assert!(context.get_next_cmd().is_none());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScriptInstanceId(pub u64);

struct SceInstance {
    id: ScriptInstanceId,
    context: SceProcContext,
    tasks: Vec<Box<dyn SceCommand>>,
    tracked: bool,
    source_override: Option<Rc<SceFile>>,
}

pub struct SceExecutionContext {
    sce: Rc<SceFile>,
    init_sce: Rc<SceFile>,
    sce_name: String,
    options: Option<SceExecutionOptions>,
    pal3a: bool,
    next_instance_id: u64,
    instances: Vec<SceInstance>,
    active_instance: Option<ScriptInstanceId>,
}

fn sce_has_proc(sce: &SceFile, proc_id: u32) -> bool {
    sce.procs.contains_key(&proc_id) && sce.proc_headers.iter().any(|header| header.id == proc_id)
}

impl SceExecutionContext {
    pub fn new(sce: Rc<SceFile>, sce_name: String, options: Option<SceExecutionOptions>) -> Self {
        Self {
            init_sce: sce.clone(),
            sce,
            sce_name,
            options,
            pal3a: false,
            next_instance_id: 1,
            instances: vec![],
            active_instance: None,
        }
    }

    pub(crate) fn enable_pal3a(&mut self) {
        self.pal3a = true;
    }

    #[cfg(test)]
    fn push_test_proc(&mut self, context: SceProcContext) -> ScriptInstanceId {
        let id = ScriptInstanceId(self.next_instance_id);
        self.next_instance_id += 1;
        self.instances.push(SceInstance {
            id,
            context,
            tasks: vec![],
            tracked: true,
            source_override: None,
        });
        id
    }

    pub fn set_sce(&mut self, sce: Rc<SceFile>, sce_name: String) {
        self.sce = sce;
        self.sce_name = sce_name;
    }

    /// Native PAL3 `0x4321b2`: procedures `< 100` (`0x64`) resolve against global `init.sce`
    /// (`0xd8c2e8`) when not defined in the active scene SCE (`0xd8c2c8`).
    fn sce_for_proc(&self, proc_id: u32) -> Rc<SceFile> {
        if let Some(source) = self
            .active_instance
            .and_then(|id| self.instances.iter().find(|inst| inst.id == id))
            .and_then(|inst| inst.source_override.as_ref())
            && sce_has_proc(source, proc_id)
        {
            return source.clone();
        }
        if proc_id < 100
            && !sce_has_proc(&self.sce, proc_id)
            && sce_has_proc(&self.init_sce, proc_id)
        {
            self.init_sce.clone()
        } else {
            self.sce.clone()
        }
    }

    pub(crate) fn has_proc(&self, proc_id: u32) -> bool {
        self.active_instance
            .and_then(|id| self.instances.iter().find(|inst| inst.id == id))
            .and_then(|inst| inst.source_override.as_ref())
            .is_some_and(|source| sce_has_proc(source, proc_id))
            || sce_has_proc(&self.sce, proc_id)
            || (proc_id < 100 && sce_has_proc(&self.init_sce, proc_id))
    }

    pub(crate) fn proc_id_by_name(&self, name: &str) -> Option<u32> {
        self.sce
            .proc_headers
            .iter()
            .find(|header| {
                header.name.eq_ignore_ascii_case(name) && self.sce.procs.contains_key(&header.id)
            })
            .map(|header| header.id)
    }

    pub fn spawn_instance(
        &mut self,
        proc_id: u32,
        tracked: bool,
        global_state: &mut GlobalState,
    ) -> Option<ScriptInstanceId> {
        if !self.has_proc(proc_id) {
            return None;
        }
        let sce = self.sce_for_proc(proc_id);
        let source_override = self
            .active_instance
            .and_then(|id| self.instances.iter().find(|inst| inst.id == id))
            .and_then(|inst| inst.source_override.clone())
            .filter(|source| sce_has_proc(source, proc_id));
        self.spawn_instance_source(sce, proc_id, tracked, global_state, source_override)
    }

    fn try_start_nav_proc(
        &mut self,
        poll: impl FnOnce() -> Option<u32>,
        global_state: &mut GlobalState,
    ) -> Option<(u32, ScriptInstanceId)> {
        // Field triggers wait for tracked scripts, including children that
        // outlive their caller. RoleInput alone is not a script-idle check.
        if global_state.asset_mgr().game().is_pal3_family() && self.has_tracked_script() {
            return None;
        }
        let proc_id = poll()?;
        self.spawn_instance(proc_id, true, global_state)
            .map(|id| (proc_id, id))
    }

    pub(crate) fn spawn_instance_from_sce(
        &mut self,
        sce: Rc<SceFile>,
        proc_id: u32,
        tracked: bool,
        global_state: &mut GlobalState,
    ) -> Option<ScriptInstanceId> {
        self.spawn_instance_source(sce.clone(), proc_id, tracked, global_state, Some(sce))
    }

    fn spawn_instance_source(
        &mut self,
        sce: Rc<SceFile>,
        proc_id: u32,
        tracked: bool,
        global_state: &mut GlobalState,
        source_override: Option<Rc<SceFile>>,
    ) -> Option<ScriptInstanceId> {
        if !sce_has_proc(&sce, proc_id) {
            return None;
        }
        let context = SceProcContext::new_from_id(sce, proc_id);
        let id = ScriptInstanceId(self.next_instance_id);
        self.next_instance_id += 1;
        self.instances.push(SceInstance {
            id,
            context,
            tasks: vec![],
            tracked,
            source_override,
        });
        self.proc_begin(proc_id, global_state);
        Some(id)
    }

    pub fn spawn_instance_by_name(
        &mut self,
        proc_name: &str,
        tracked: bool,
        global_state: &mut GlobalState,
    ) -> Option<ScriptInstanceId> {
        let proc_id = self.proc_id_by_name(proc_name)?;
        self.spawn_instance(proc_id, tracked, global_state)
    }

    pub fn is_instance_alive(&self, id: ScriptInstanceId) -> bool {
        self.instances.iter().any(|inst| inst.id == id)
    }

    pub fn has_tracked_script(&self) -> bool {
        self.instances.iter().any(|inst| inst.tracked)
    }

    pub fn tracked_instance_ids(&self) -> Vec<ScriptInstanceId> {
        self.instances
            .iter()
            .filter(|inst| inst.tracked)
            .map(|inst| inst.id)
            .collect()
    }

    pub fn reset_instances(&mut self) {
        self.instances.clear();
        self.active_instance = None;
    }

    pub(super) fn snapshot_instance_ids(&self) -> Vec<ScriptInstanceId> {
        self.instances.iter().map(|inst| inst.id).collect()
    }

    pub(super) fn set_active_instance(&mut self, id: Option<ScriptInstanceId>) {
        self.active_instance = id;
    }

    pub(super) fn take_instance_tasks(
        &mut self,
        id: ScriptInstanceId,
    ) -> Option<Vec<Box<dyn SceCommand>>> {
        let inst = self.instances.iter_mut().find(|inst| inst.id == id)?;
        Some(std::mem::take(&mut inst.tasks))
    }

    pub(super) fn restore_instance_tasks(
        &mut self,
        id: ScriptInstanceId,
        tasks: Vec<Box<dyn SceCommand>>,
    ) {
        if let Some(inst) = self.instances.iter_mut().find(|inst| inst.id == id) {
            inst.tasks = tasks;
        }
    }

    pub(super) fn any_instance_task(&self, predicate: impl Fn(&dyn SceCommand) -> bool) -> bool {
        self.instances
            .iter()
            .any(|inst| inst.tasks.iter().any(|cmd| predicate(cmd.as_ref())))
    }

    pub(super) fn get_next_cmd_for_instance(
        &mut self,
        id: ScriptInstanceId,
        global_state: &mut GlobalState,
    ) -> Option<Box<dyn SceCommand>> {
        let index = self.instances.iter().position(|inst| inst.id == id)?;
        if self.instances[index].context.proc_completed() {
            let proc_id = self.instances[index].context.proc_id;
            debug!("Sce proc {} (instance {:?}) completed", proc_id, id);
            self.instances.remove(index);
            self.proc_end(proc_id, global_state);
            return None;
        }
        self.instances[index].context.decode_next_cmd(self.pal3a)
    }

    fn active_proc_context(&self) -> Option<&SceProcContext> {
        if let Some(id) = self.active_instance {
            self.instances
                .iter()
                .find(|inst| inst.id == id)
                .map(|inst| &inst.context)
        } else {
            self.instances.last().map(|inst| &inst.context)
        }
    }

    fn active_proc_context_mut(&mut self) -> Option<&mut SceProcContext> {
        if let Some(id) = self.active_instance {
            self.instances
                .iter_mut()
                .find(|inst| inst.id == id)
                .map(|inst| &mut inst.context)
        } else {
            self.instances.last_mut().map(|inst| &mut inst.context)
        }
    }

    pub fn call_proc(&mut self, proc_id: u32, global_state: &mut GlobalState) {
        let tracked = self
            .active_instance
            .and_then(|id| self.instances.iter().find(|inst| inst.id == id))
            .map_or(true, |parent| parent.tracked);
        self.spawn_instance(proc_id, tracked, global_state);
    }

    pub fn try_call_proc_by_name(&mut self, proc_name: &str, global_state: &mut GlobalState) {
        self.spawn_instance_by_name(proc_name, true, global_state);
    }

    pub fn jump_to(&mut self, addr: u32) {
        self.active_proc_context_mut().unwrap().jump_to(addr);
    }

    pub(super) fn finish_current_proc(&mut self) {
        if let Some(context) = self.active_proc_context_mut() {
            context.program_counter = context.sce.procs[&context.proc_id].inst.len();
        }
    }

    pub fn set_local(&mut self, var: i16, value: i32) {
        self.active_proc_context_mut()
            .unwrap()
            .set_local(var, value);
    }

    pub(super) fn run_mode(&self) -> i32 {
        self.active_proc_context()
            .map(|context| i32::from(context.run_mode))
            .unwrap_or(1)
    }

    pub(super) fn set_run_mode(&mut self, value: i32) {
        if let Some(context) = self.active_proc_context_mut() {
            context.run_mode = value as u8;
        }
    }

    pub fn get_local(&self, var: i16) -> Option<i32> {
        self.active_proc_context().unwrap().get_local(var)
    }

    pub(super) fn get_typed_local(&self, var: i16, kind: u8) -> Option<i32> {
        self.active_proc_context()?.get_typed_local(var, kind)
    }

    pub fn current_proc_context_mut(&mut self) -> &mut SceProcContext {
        self.active_proc_context_mut().unwrap()
    }

    pub(super) fn try_current_proc_context_mut(&mut self) -> Option<&mut SceProcContext> {
        self.active_proc_context_mut()
    }

    /// Whether any registered SCE procedure is currently executing. Read by the agent server
    /// for `/v1/state.script_running`.
    pub fn is_running(&self) -> bool {
        !self.instances.is_empty()
    }

    /// Canonical module for future calls (e.g. `"q01"`, `"init"`).
    /// Existing procedures retain their source across [`Self::set_sce`].
    pub fn sce_name(&self) -> &str {
        &self.sce_name
    }

    /// Numeric id of the active procedure instance,
    /// when one is running. Used by the agent server snapshot to surface the
    /// "currently executing script function" the same way PAL4's
    /// `current_script_fn` does for AngelScript.
    pub fn current_proc_id(&self) -> Option<u32> {
        self.active_proc_context().map(|p| p.proc_id())
    }

    /// Name of the active procedure instance, when
    /// one is running. Resolved against the procedure's retained `SceFile`, even
    /// after a reload.
    pub fn current_proc_name(&self) -> Option<String> {
        let context = self.active_proc_context()?;
        context
            .sce
            .proc_headers
            .iter()
            .find(|h| h.id == context.proc_id())
            .map(|h| h.name.clone())
    }

    pub(super) fn register_pal3a_camera_task(
        &mut self,
        scene: ComRc<IScnSceneComponent>,
        wait: bool,
    ) {
        if let Some(proc) = self.active_proc_context_mut() {
            proc.pal3a_camera_tasks.push((scene, wait));
        }
    }

    pub(super) fn clear_pal3a_detached_camera_tasks(&mut self) {
        if let Some(proc) = self.active_proc_context_mut() {
            proc.pal3a_camera_tasks.retain(|(_, wait)| *wait);
        }
    }

    fn pal3a_camera_blocks_instance(&self, id: ScriptInstanceId) -> bool {
        self.instances
            .iter()
            .find(|instance| instance.id == id)
            .is_some_and(|instance| {
                instance
                    .context
                    .pal3a_camera_tasks
                    .iter()
                    .any(|(_, wait)| *wait)
            })
    }

    fn retain_pal3a_camera_scene(&mut self, current: Option<&ComRc<IScnSceneComponent>>) {
        for instance in &mut self.instances {
            instance.context.pal3a_camera_tasks.retain(|(scene, _)| {
                current.is_some_and(|current| std::ptr::eq(&**current, &**scene))
            });
        }
    }

    fn tick_pal3a_camera_tasks(
        &mut self,
        id: ScriptInstanceId,
        scene: Option<&ComRc<IScnSceneComponent>>,
        tick_blocking: bool,
        delta: f32,
    ) {
        let Some(scene) = scene else { return };
        let scene = scene.inner::<ScnScene>();
        let Some(instance) = self.instances.iter_mut().find(|instance| instance.id == id) else {
            return;
        };
        let tasks = &mut instance.context.pal3a_camera_tasks;
        // PAL3A 43af1b visits blocking work first, then the detached list.
        if tick_blocking {
            tasks.retain(|(_, wait)| !*wait || scene.step_camera_tween(delta));
        }
        tasks.retain(|(_, wait)| *wait || scene.step_camera_tween(delta));
    }

    fn proc_begin(&self, proc_id: u32, global_state: &mut GlobalState) {
        if let Some(options) = &self.options {
            for hook in &options.proc_hooks {
                hook.proc_begin(&self.sce_name, proc_id, global_state)
            }
        }
    }

    fn proc_end(&self, proc_id: u32, global_state: &mut GlobalState) {
        if let Some(options) = &self.options {
            for hook in &options.proc_hooks {
                hook.proc_end(&self.sce_name, proc_id, global_state)
            }
        }
    }
}

#[cfg(test)]
mod command_issue_tests {
    use super::*;
    use std::collections::VecDeque;

    fn step(
        cmd: impl SceCommand + 'static,
        completed: bool,
        run_mode: i32,
    ) -> (Box<dyn SceCommand>, bool, i32) {
        (Box::new(cmd), completed, run_mode)
    }

    #[test]
    fn sequential_mode_joins_parallel_tasks_before_issuing_the_next_action() {
        for parallel_mode in [0, 2] {
            let mut steps = VecDeque::from([
                step(
                    SceCommandScriptRunMode::new(parallel_mode),
                    true,
                    parallel_mode,
                ),
                step(SceCommandIdle::new(1.), false, parallel_mode),
                step(
                    SceCommandRoleShowAction::new(0, "j05".into(), -2),
                    false,
                    parallel_mode,
                ),
                step(SceCommandScriptRunMode::new(1), true, 1),
                step(SceCommandRoleEndAction::new(0), false, 1),
            ]);
            let tasks = issue_commands(|| steps.pop_front());
            assert_eq!(tasks.len(), 2);
            assert_eq!(steps.len(), 1);
            let next_tasks = issue_commands(|| steps.pop_front());
            assert_eq!(next_tasks.len(), 1);
            assert!(steps.is_empty());
        }
    }

    #[test]
    fn sequential_mode_without_pending_tasks_runs_until_the_first_wait() {
        let mut steps = VecDeque::from([
            step(SceCommandScriptRunMode::new(1), true, 1),
            step(SceCommandRoleShowAction::new(0, "idle".into(), -1), true, 1),
            step(SceCommandIdle::new(1.), false, 1),
            step(SceCommandRoleEndAction::new(0), false, 1),
        ]);
        assert_eq!(issue_commands(|| steps.pop_front()).len(), 1);
        assert_eq!(steps.len(), 1);
    }

    #[test]
    fn unfinished_script_barriers_stop_parallel_issuing_but_completed_ones_do_not() {
        for completed in [false, true] {
            let mut steps = VecDeque::from([
                step(SceCommandCombatBoss::new(1, 0, 0, 0, 0, 0), completed, 2),
                step(SceCommandIdle::new(1.), false, 2),
            ]);
            assert_eq!(issue_commands(|| steps.pop_front()).len(), 1);
            assert_eq!(steps.len(), usize::from(!completed));
        }
    }
}

#[cfg(test)]
mod module_lifetime_tests {
    use super::*;
    use crate::openpal3::loaders::sce_loader::{SceLocalVar, SceProc, SceProcHeader};

    fn file(id: u32, name: &str, value: i32) -> Rc<SceFile> {
        Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id,
                offset: 0,
                name: name.into(),
            }],
            procs: HashMap::from([(
                id,
                SceProc {
                    id,
                    name: name.into(),
                    local_vars: vec![SceLocalVar {
                        unknown: 1,
                        unknown_vec: value.to_le_bytes().to_vec(),
                    }],
                    inst: [vec![2, 0, 0, 0], value.to_le_bytes().to_vec()].concat(),
                },
            )]),
        })
    }

    #[test]
    fn native_run_mode_follows_its_owner_and_truncates_to_a_byte() {
        let old = file(1701, "_a_1", 0);
        let mut context = SceExecutionContext::new(old.clone(), "a".into(), None);
        context.push_test_proc(SceProcContext::new_from_id(old.clone(), 1701));
        context.set_run_mode(257);
        assert_eq!(context.run_mode(), 1);
        context.set_run_mode(256);
        assert_eq!(context.run_mode(), 0);
        context.push_test_proc(SceProcContext::new_from_id(old, 1701));
        assert_eq!(context.run_mode(), 1);
        context.set_run_mode(-1);
        assert_eq!(context.run_mode(), 255);
        context.instances.pop();
        assert_eq!(context.run_mode(), 0);
        context.set_sce(file(1701, "_b_1", 0), "b".into());
        assert_eq!(context.run_mode(), 0);
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_RUNMODES_ORACLE from local original executable"]
    fn original_run_mode_owners_and_operand_widths_match() {
        #[derive(serde::Deserialize)]
        struct Oracle {
            ownership: Vec<Case>,
        }
        #[derive(serde::Deserialize)]
        struct Case {
            value: i32,
            source: String,
            mode: u8,
            first_length: usize,
            body: Vec<u8>,
            snapshots: Vec<Vec<u8>>,
            fresh_mode: u8,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_RUNMODES_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.ownership.is_empty());
        for case in oracle.ownership {
            let mut sce = file(1701, "owner", case.value);
            Rc::get_mut(&mut sce)
                .unwrap()
                .procs
                .get_mut(&1701)
                .unwrap()
                .inst = case.body;
            let mut context = SceExecutionContext::new(sce.clone(), "owner".into(), None);
            let mut first = SceProcContext::new_from_id(sce.clone(), 1701);
            let expected = match case.source.as_str() {
                "literal" => ScalarOperand::Literal(case.value),
                "local" => ScalarOperand::Variable(0),
                "global" => ScalarOperand::Variable(-32768),
                _ => panic!("unknown oracle source"),
            };
            assert_eq!(
                first.get_next_cmd().unwrap().debug(),
                format!("SceCommandScriptRunMode {{ mode: {expected:?} }}")
            );
            assert_eq!(first.program_counter, case.first_length);
            assert_eq!(
                first.get_next_cmd().unwrap().debug(),
                "SceCommandScriptRunMode { mode: Literal(1) }"
            );
            assert!(first.proc_completed());
            context.push_test_proc(first);
            context.set_run_mode(case.value);
            assert_eq!(context.run_mode(), i32::from(case.mode));
            context.push_test_proc(SceProcContext::new_from_id(sce.clone(), 1701));
            assert_eq!(context.run_mode(), 1);
            assert_eq!(
                context
                    .instances
                    .iter()
                    .map(|p| p.context.run_mode)
                    .collect::<Vec<_>>(),
                case.snapshots[0]
            );
            context.set_run_mode(case.value);
            assert_eq!(
                context
                    .instances
                    .iter()
                    .map(|p| p.context.run_mode)
                    .collect::<Vec<_>>(),
                case.snapshots[1]
            );
            context.push_test_proc(SceProcContext::new_from_id(sce, 1701));
            assert_eq!(context.run_mode(), i32::from(case.fresh_mode));
        }
    }

    #[test]
    fn replacement_keeps_active_definition_but_changes_future_lookup() {
        for replacement_id in [1701, 1702] {
            let old = file(1701, "_a_1", 17);
            let mut context = SceExecutionContext::new(old.clone(), "a".into(), None);
            let mut active = SceProcContext::new_from_id(old.clone(), 1701);
            active.set_local(0, 27);
            context.push_test_proc(active);
            context.set_sce(file(replacement_id, "_b_1", 33), "b".into());
            drop(old);

            assert_eq!(context.current_proc_name().as_deref(), Some("_a_1"));
            assert_eq!(context.get_local(0), Some(27));
            assert_eq!(context.proc_id_by_name("_a_1"), None);
            assert_eq!(context.proc_id_by_name("_b_1"), Some(replacement_id));
            assert_eq!(
                context
                    .current_proc_context_mut()
                    .get_next_cmd()
                    .unwrap()
                    .debug(),
                "SceCommandScriptRunMode { mode: Literal(17) }"
            );
            let fresh = SceProcContext::new_from_name(context.sce.clone(), "_b_1").unwrap();
            assert_eq!(fresh.get_local(0), Some(33));
            context.push_test_proc(fresh);
            assert_eq!(context.current_proc_name().as_deref(), Some("_b_1"));
            context.instances.pop();
            assert_eq!(context.current_proc_name().as_deref(), Some("_a_1"));
            assert!(context.current_proc_context_mut().proc_completed());
            context.instances.pop();
            assert_eq!(context.current_proc_name(), None);
        }
    }

    #[test]
    fn registered_instances_enforce_call16_frame_snapshot_tracking_generation_ids_and_reload() {
        use std::sync::{Arc, Mutex};

        struct TraceHooks(Arc<Mutex<Vec<String>>>);
        impl SceProcHooks for TraceHooks {
            fn proc_begin(&self, sce_name: &str, proc_id: u32, _global_state: &mut GlobalState) {
                self.0
                    .lock()
                    .unwrap()
                    .push(format!("begin:{sce_name}:{proc_id}"));
            }
            fn proc_end(&self, sce_name: &str, proc_id: u32, _global_state: &mut GlobalState) {
                self.0
                    .lock()
                    .unwrap()
                    .push(format!("end:{sce_name}:{proc_id}"));
            }
        }

        let make_proc = |id: u32, name: &str, inst: Vec<u8>| SceProc {
            id,
            name: name.into(),
            local_vars: vec![],
            inst,
        };
        let encode_call = |proc_id: u32| {
            let mut b = vec![16, 0, 0, 0];
            b.extend_from_slice(&proc_id.to_le_bytes());
            b
        };
        let encode_run_mode = |mode: i32| {
            let mut b = vec![2, 0, 0, 0];
            b.extend_from_slice(&mode.to_le_bytes());
            b
        };

        // Parent (100) calls child A (200) and child B (201), then finishes on frame 1.
        let mut parent_inst = encode_call(200);
        parent_inst.extend_from_slice(&encode_call(201));
        parent_inst.extend_from_slice(&[145, 0, 0, 0, 1, 0, 0, 0]);
        parent_inst.extend_from_slice(&encode_run_mode(1));
        let sce = Rc::new(SceFile {
            proc_num: 3,
            proc_headers: vec![
                SceProcHeader {
                    id: 100,
                    offset: 0,
                    name: "parent".into(),
                },
                SceProcHeader {
                    id: 200,
                    offset: 0,
                    name: "child_a".into(),
                },
                SceProcHeader {
                    id: 201,
                    offset: 0,
                    name: "child_b".into(),
                },
            ],
            procs: HashMap::from([
                (100, make_proc(100, "parent", parent_inst)),
                (200, make_proc(200, "child_a", encode_run_mode(0))),
                (201, make_proc(201, "child_b", encode_run_mode(1))),
            ]),
        });

        let trace = Arc::new(Mutex::new(Vec::new()));
        let mut context = SceExecutionContext::new(
            sce.clone(),
            "m01".into(),
            Some(SceExecutionOptions {
                proc_hooks: vec![Box::new(TraceHooks(trace.clone()))],
            }),
        );
        context.enable_pal3a();
        struct TestAudio;
        struct TestSource;
        impl radiance::audio::AudioEngine for TestAudio {
            fn create_source(&self) -> Box<dyn radiance::audio::AudioMemorySource> {
                Box::new(TestSource)
            }
            fn create_custom_decoder_source(
                &self,
            ) -> Box<dyn radiance::audio::AudioCustomDecoderSource> {
                unimplemented!()
            }
        }
        impl radiance::audio::AudioSource for TestSource {
            fn update(&mut self) {}
            fn play(&mut self, _: bool) {}
            fn restart(&mut self) {}
            fn pause(&mut self) {}
            fn resume(&mut self) {}
            fn stop(&mut self) {}
            fn state(&self) -> radiance::audio::AudioSourceState {
                radiance::audio::AudioSourceState::Stopped
            }
        }
        impl radiance::audio::AudioMemorySource for TestSource {
            fn set_data(&mut self, _: Vec<u8>, _: radiance::audio::Codec) {}
        }

        struct TempDir(std::path::PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let temp_dir = TempDir(
            std::env::temp_dir().join(format!("openpal3_sce_vm_test_{}", std::process::id())),
        );
        std::fs::create_dir_all(&temp_dir.0).unwrap();
        std::fs::write(temp_dir.0.join("music.txt"), b"").unwrap();
        let vfs = mini_fs::MiniFs::new(true).mount(
            "/basedata/basedata/datascript",
            mini_fs::LocalFs::new(&temp_dir.0),
        );
        let asset_mgr = Rc::new(AssetManager::new_for_game(
            Rc::new(crate::openpal3::scene::mechanism_tests::UnusedFactory),
            Rc::new(vfs),
            crate::GameType::PAL3A,
        ));
        let mut gs = GlobalState::new(
            asset_mgr,
            Rc::new(TestAudio),
            Rc::new(RefCell::new(
                crate::openpal3::states::persistent_state::PersistentState::new("OpenPAL3A".into()),
            )),
        );

        // A running untracked script does not prevent navigation from starting a proc.
        let untracked_id = context.spawn_instance(200, false, &mut gs).unwrap();
        let (_, parent_id) = context.try_start_nav_proc(|| Some(100), &mut gs).unwrap();
        assert_eq!(untracked_id, ScriptInstanceId(1));
        assert_eq!(parent_id, ScriptInstanceId(2));
        assert_eq!(context.tracked_instance_ids(), vec![parent_id]);
        assert!(gs.adv_input_enabled());
        assert!(
            context
                .try_start_nav_proc(|| panic!("polled NAV with a tracked parent"), &mut gs)
                .is_none()
        );

        // Children spawned by the parent first tick on the following frame.
        let snapshot1 = context.snapshot_instance_ids();
        assert_eq!(snapshot1, vec![untracked_id, parent_id]);

        context.set_active_instance(Some(parent_id));
        let cmd1 = context
            .get_next_cmd_for_instance(parent_id, &mut gs)
            .unwrap();
        assert_eq!(cmd1.debug(), "SceCommandCall { proc_id: 200 }");
        context.call_proc(200, &mut gs);
        let cmd2 = context
            .get_next_cmd_for_instance(parent_id, &mut gs)
            .unwrap();
        assert_eq!(cmd2.debug(), "SceCommandCall { proc_id: 201 }");
        context.call_proc(201, &mut gs);
        assert_eq!(
            context
                .get_next_cmd_for_instance(parent_id, &mut gs)
                .unwrap()
                .debug(),
            "SceCommandAverageLv { role_id: 1, offset: 0 }"
        );
        assert_eq!(
            context
                .get_next_cmd_for_instance(parent_id, &mut gs)
                .unwrap()
                .debug(),
            "SceCommandScriptRunMode { mode: Literal(1) }"
        );
        // Parent finishes on the same frame!
        assert!(
            context
                .get_next_cmd_for_instance(parent_id, &mut gs)
                .is_none()
        );
        context.set_active_instance(None);

        assert!(!context.is_instance_alive(parent_id));
        // Children inherit parent's tracked=true in insertion order with monotonic IDs 3, 4.
        assert_eq!(
            context.tracked_instance_ids(),
            vec![ScriptInstanceId(3), ScriptInstanceId(4)]
        );
        assert!(context.is_instance_alive(ScriptInstanceId(3)));
        assert!(context.is_instance_alive(ScriptInstanceId(4)));
        assert!(gs.adv_input_enabled());
        assert!(
            context
                .try_start_nav_proc(|| panic!("polled NAV with tracked children"), &mut gs)
                .is_none()
        );

        // Reloading module with empty table does not cancel live children; missing Call returns None.
        context.set_sce(
            Rc::new(SceFile {
                proc_num: 0,
                proc_headers: vec![],
                procs: HashMap::new(),
            }),
            "m02".into(),
        );
        assert!(context.spawn_instance(200, true, &mut gs).is_none());
        assert!(context.is_instance_alive(ScriptInstanceId(3)));

        // Frame 2 snapshot retains the untracked root and both tracked children.
        assert_eq!(
            context.snapshot_instance_ids(),
            vec![untracked_id, ScriptInstanceId(3), ScriptInstanceId(4)]
        );
        for id in [ScriptInstanceId(3), ScriptInstanceId(4)] {
            assert!(context.get_next_cmd_for_instance(id, &mut gs).is_some());
            assert!(context.get_next_cmd_for_instance(id, &mut gs).is_none());
        }
        context.set_sce(sce, "m01".into());
        let (_, next) = context.try_start_nav_proc(|| Some(100), &mut gs).unwrap();
        assert_eq!(next, ScriptInstanceId(5));

        // Reset clears instances without reusing generation IDs.
        context.reset_instances();
        assert!(!context.is_running());
        assert!(!context.has_tracked_script());
        assert!(!context.is_instance_alive(next));
    }

    #[test]
    fn global_procs_below_100_resolve_against_retained_init_sce_after_scene_switch() {
        let init_sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 99,
                offset: 0,
                name: "_hide_start".to_string(),
            }],
            procs: HashMap::from([(
                99,
                SceProc {
                    id: 99,
                    name: "_hide_start".to_string(),
                    local_vars: vec![],
                    inst: vec![],
                },
            )]),
        });
        let scene_sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1001,
                offset: 0,
                name: "_scene_proc".to_string(),
            }],
            procs: HashMap::from([(
                1001,
                SceProc {
                    id: 1001,
                    name: "_scene_proc".to_string(),
                    local_vars: vec![],
                    inst: vec![],
                },
            )]),
        });

        let mut ctx = SceExecutionContext::new(init_sce, "init".to_string(), None);
        ctx.set_sce(scene_sce, "q01".to_string());
        assert!(ctx.has_proc(99));
        assert!(ctx.has_proc(1001));
        assert!(!ctx.has_proc(98));
        assert!(!ctx.has_proc(1002));
    }
}
