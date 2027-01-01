use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
use radiance::{comdef::IEntity, math::Vec3};

use crate::{
    as_params,
    scripting::angelscript::{ContinuationState, ScriptModule, ScriptVm},
};

use super::{Pal4FunctionState, create_context, get_str};
use crate::openpal4::{scene::Pal4Scene, session::PendingSceneLoad, vm_context::Pal4VmContext};

pub(super) fn arena_load(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(
        vm,
        scn_str: i32,
        block_str: i32,
        data_str: i32,
        show_loading: i32
    );

    let scn = get_str(vm, scn_str as usize).unwrap();
    let block = get_str(vm, block_str as usize).unwrap();

    // Keep the opt-in timer scoped to the outgoing block until retail's
    // teardown behavior is known. The native request itself does not clear it.
    vm.vm_context.clear_time_script();

    // All scene swaps route through the deferred path so the
    // engine maintains a single invariant: pending_scene_load is
    // armed → director observes it in `update()` → spawns a
    // `Pal4TransitionDirector` that performs the swap during its
    // Loading phase → bumps `deferred_load_generation` → this
    // continuation resumes and wires up the `<scene>_<block>_init`
    // entry function. `show_loading == 0` only changes whether the
    // transition director paints overlay frames (silent → no
    // PAINTING / HOLDING; just an inline scene swap inside the
    // transition's Loading phase).
    let silent = show_loading == 0;
    let baseline = vm.vm_context.session().deferred_load_generation();
    let sub_block = get_str(vm, data_str as usize).unwrap_or_default();
    log::info!(
        "giArenaLoad: scene='{}' block='{}' sub_block='{}' silent={}",
        scn,
        block,
        sub_block,
        silent
    );
    vm.vm_context
        .session()
        .request_scene_load(PendingSceneLoad {
            scene: scn.clone(),
            block: block.clone(),
            sub_block: sub_block.clone(),
            silent,
            wait_for_arena_ready: true,
        });
    let scn_owned = scn.clone();
    let block_owned = block.clone();
    let sub_owned = sub_block.clone();
    Pal4FunctionState::Yield(Box::new(move |vm, _delta_sec| {
        if vm.vm_context.session().deferred_load_generation() == baseline {
            return ContinuationState::Loop;
        }
        // The director performed the load (success or failure) —
        // on failure, abort the surrounding script so follow-up
        // `giPlayer*` ops don't run against a half-loaded scene.
        if !vm.vm_context.session().last_deferred_load_succeeded() {
            log::error!(
                "giArenaLoad: deferred load_scene failed for scene='{}' \
                 block='{}'; aborting current script to prevent cascading \
                 panics.",
                scn_owned,
                block_owned
            );
            vm.abort_script();
            return ContinuationState::Completed;
        }
        let module = vm.vm_context.scene.borrow().module.clone().unwrap();
        set_block_init_function(vm, module, &scn_owned, &block_owned, &sub_owned);
        ContinuationState::Completed
    }))
}

/// Wire the VM to a freshly loaded block's `<scene>_<block>_init`
/// entry function.
///
/// When `giArenaLoad` named a gameplay-data sub-block (e.g. `M06/1`
/// with data `1a`), the init function belongs to the *sub-block*
/// (`M06_1A_init`) — the geometry block itself often has none. The
/// script spells sub-blocks in lower case while the compiled function
/// names keep the original case, so the lookup is case-insensitive.
fn set_block_init_function(
    vm: &mut ScriptVm<Pal4VmContext>,
    module: Rc<RefCell<ScriptModule>>,
    scene: &str,
    block: &str,
    sub_block: &str,
) {
    let mut candidates: Vec<String> = vec![];
    if !sub_block.is_empty() {
        candidates.push(format!("{}_{}_init", scene, sub_block));
    }
    candidates.push(format!("{}_{}_init", scene, block));

    for candidate in &candidates {
        let resolved = module
            .borrow()
            .functions
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(candidate))
            .map(|f| f.name.clone());
        if let Some(name) = resolved {
            vm.set_function_by_name2(module, &name);
            return;
        }
    }

    log::warn!(
        "No block init function found for scene='{}' block='{}' sub_block='{}' \
         (tried {:?})",
        scene,
        block,
        sub_block,
        candidates
    );
}

pub(super) fn arena_ready(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let mut scene = vm.vm_context.scene.borrow_mut();
    if scene.waiting_for_arena_ready {
        scene.reset_keyboard_walk();
    }
    scene.set_waiting_for_arena_ready(false);
    scene.reanchor_field_pet();
    Pal4FunctionState::Completed
}

pub(super) fn arena_ready_restore(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

pub(super) fn arena_hint(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

pub(super) fn arena_come_from_here(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _arena_name: i32, _come_from_here_name: i32);
    vm.set_ret_value(1);
    Pal4FunctionState::Completed
}

pub(super) fn arena_get_name(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let name = vm.vm_context.persistent_state().scene_name().to_owned();
    vm.robj = vm.push_object(name);
    Pal4FunctionState::Completed
}

pub(super) fn arena_get_area(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let area = vm
        .vm_context
        .persistent_state()
        .gameplay_block_name()
        .to_owned();
    vm.robj = vm.push_object(area);
    Pal4FunctionState::Completed
}

pub(super) fn system_exchange(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_exchange_type:i32);
    Pal4FunctionState::Completed
}

pub(super) fn monster_stop_pursuit(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.scene.borrow_mut().stop_monster_pursuit();
    Pal4FunctionState::Completed
}

pub(super) fn get_goods_open_condition(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, goods_id: i32);
    let condition = vm.vm_context.session().goods_open_condition(goods_id);
    vm.set_ret_value(condition);
    Pal4FunctionState::Completed
}

pub(super) fn set_goods_open_condition(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, goods_id: i32, condition: i32);
    vm.vm_context
        .session_mut()
        .set_goods_open_condition(goods_id, condition);
    Pal4FunctionState::Completed
}

pub(super) fn open_weather(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, weather_id: i32);
    vm.vm_context
        .scene
        .borrow()
        .open_script_weather(&vm.vm_context.loader, weather_id);
    Pal4FunctionState::Completed
}

pub(super) fn close_weather(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.scene.borrow().close_script_weather();
    Pal4FunctionState::Completed
}

pub(super) fn set_minimap_expmode(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, mode: i32);
    vm.vm_context.session().set_minimap_expmode(mode);
    Pal4FunctionState::Completed
}

pub(super) fn get_randnum(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, min: i32, max: i32);
    let v = vm.vm_context.loader.crt_random().script_integer(min, max);
    vm.set_ret_value(v);
    Pal4FunctionState::Completed
}

pub(super) fn set_temp_game_state(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_state:i32);
    Pal4FunctionState::Completed
}

pub(super) fn flush_tail_y_angle(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.flush_tail_y_angle();
    Pal4FunctionState::Completed
}

pub(super) fn set_object_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, object_name: i32, is_visible: i32);

    let object_name = get_str(vm, object_name as usize).unwrap_or_default();
    vm.vm_context
        .enable_object(&object_name, is_visible as u8 != 0);

    Pal4FunctionState::Completed
}

pub(super) fn gom_touch(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32);
    let name = get_str(vm, file_str as usize).unwrap_or_default();
    if !vm.touch_named_gob(&name) {
        log::debug!("giGOMTouch: '{}' unavailable or unsupported", name);
    }
    Pal4FunctionState::Completed
}

pub(super) fn open_movie_flag(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, flag_id: i32);
    if let Err(error) = vm.vm_context.session().unlock_movie(flag_id) {
        log::warn!("giOpenMovieFlag({flag_id}): {error:#}");
    }
    Pal4FunctionState::Completed
}

pub(super) fn add_quest_complete_percentage(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, percentage: i32);
    // Retail writes into the ElapsedTime key object, not quest progress.
    log::debug!("Ignoring unused giAddQuestComplatePercentage({percentage})");
    Pal4FunctionState::Completed
}

pub(super) fn monster_set_hide(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, show_monster: i32);
    if let Some(name) = get_str(vm, file_str as usize) {
        vm.vm_context.scene.borrow_mut().set_script_monster_visible(
            &name,
            show_monster as u8 != 0,
            false,
        );
    }
    Pal4FunctionState::Completed
}

pub(super) fn game_object_set_research(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, research: i32);
    if let Some(name) = get_str(vm, file_str as usize) {
        vm.vm_context
            .scene
            .borrow()
            .set_object_research_enabled(&name, research as u8 != 0);
    }
    Pal4FunctionState::Completed
}

pub(super) fn world_map_set_state(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, state_id: i32);
    if let Some(name) = get_str(vm, file_str as usize) {
        vm.vm_context.session().set_world_map_state(&name, state_id);
    }
    Pal4FunctionState::Completed
}

pub(super) fn always_jump(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, jump: i32);
    vm.vm_context.set_leap_override(jump as u8 != 0);
    Pal4FunctionState::Completed
}

pub(super) fn effect_play(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, repeats: i32, x: f32, y: f32, z: f32);
    if let Some(name) = get_str(vm, file_str as usize) {
        let context = vm.vm_context();
        context.scene.borrow().play_script_effect(
            &context.loader,
            &name,
            repeats,
            Vec3::new(x, y, z),
        );
    }
    Pal4FunctionState::Completed
}

pub(super) fn effect_play_with_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, repeats: i32, player_id: i32);
    play_at_actor(vm, file_str, repeats, |scene| {
        scene.try_get_player(player_id as usize)
    })
}

pub(super) fn effect_play_with_current_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, repeats: i32);
    let leader = vm.vm_context().leader();
    play_at_actor(vm, file_str, repeats, |scene| scene.try_get_player(leader))
}

pub(super) fn effect_play_with_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, repeats: i32, npc_file_str: i32);
    let Some(npc_name) = get_str(vm, npc_file_str as usize) else {
        return Pal4FunctionState::Completed;
    };
    play_at_actor(vm, file_str, repeats, |scene| scene.get_npc(&npc_name))
}

fn play_at_actor(
    vm: &mut ScriptVm<Pal4VmContext>,
    file_str: i32,
    repeats: i32,
    entity: impl FnOnce(&Pal4Scene) -> Option<ComRc<IEntity>>,
) -> Pal4FunctionState {
    if let Some(name) = get_str(vm, file_str as usize) {
        let context = vm.vm_context();
        let scene = context.scene.borrow();
        if let Some(actor) = entity(&scene) {
            scene.play_script_effect_at_actor(&context.loader, &name, repeats, &actor);
        }
    }
    Pal4FunctionState::Completed
}

pub(super) fn effect_play_with_obj(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, repeats: i32, obj_file_str: i32);
    if let (Some(name), Some(object_name)) = (
        get_str(vm, file_str as usize),
        get_str(vm, obj_file_str as usize),
    ) {
        let context = vm.vm_context();
        context.scene.borrow().play_script_effect_with_object(
            &context.loader,
            &name,
            repeats,
            &object_name,
        );
    }
    Pal4FunctionState::Completed
}

pub(super) fn effect_stop_with_obj(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, obj_file_str: i32);
    if let Some(object_name) = get_str(vm, obj_file_str as usize) {
        vm.vm_context()
            .scene
            .borrow()
            .stop_script_effect_with_object(&object_name);
    }
    Pal4FunctionState::Completed
}

pub(super) fn monster_set_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, monster_file_str: i32, visible_monster: i32);
    if let Some(name) = get_str(vm, monster_file_str as usize) {
        vm.vm_context.scene.borrow_mut().set_script_monster_visible(
            &name,
            visible_monster as u8 != 0,
            true,
        );
    }
    Pal4FunctionState::Completed
}

pub(super) fn event_volume_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, event_name: i32, visible: i32);
    if let Some(name) = get_str(vm, event_name as usize) {
        vm.vm_context
            .scene
            .borrow()
            .set_event_volume_visible(&name, visible as u8 != 0);
    }
    Pal4FunctionState::Completed
}

pub(super) fn get_visible_object(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, obj_file_str: i32);
    let name = get_str(vm, obj_file_str as usize).unwrap_or_default();
    let visible = vm.vm_context.scene.borrow().object_active(&name);
    vm.set_ret_value(if visible { 1 } else { 0 });
    log::debug!("giGetVisibleObject '{}' -> {}", name, visible);
    Pal4FunctionState::Completed
}

pub(super) fn get_visible_monster(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, monster_file_str: i32);
    let visible = get_str(vm, monster_file_str as usize)
        .is_some_and(|name| vm.vm_context.scene.borrow().script_monster_visible(&name));
    vm.set_ret_value(i32::from(visible));
    Pal4FunctionState::Completed
}

pub(super) fn gob_attach_to_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, object: i32, effect: i32, player: i32, left: i32);
    attach_gob_hand(vm, object, effect, left, |scene| {
        scene.try_get_player(player as usize)
    })
}

pub(super) fn gob_attach_to_current_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, object: i32, effect: i32, left: i32);
    let player = vm.vm_context().leader();
    attach_gob_hand(vm, object, effect, left, |scene| {
        scene.try_get_player(player)
    })
}

pub(super) fn gob_detach_from_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, player: i32);
    detach_gob_hands(vm, |scene| scene.try_get_player(player as usize))
}

pub(super) fn gob_detach_from_current_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let player = vm.vm_context().leader();
    detach_gob_hands(vm, |scene| scene.try_get_player(player))
}

pub(super) fn effect_attach_to_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, effect_file_str: i32, left: i32);
    attach_hand_effect(vm, effect_file_str, left, |scene| {
        scene.try_get_player(player_id as usize)
    })
}

pub(super) fn effect_attach_to_current_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, effect_file_str: i32, left: i32);
    let leader = vm.vm_context().leader();
    attach_hand_effect(vm, effect_file_str, left, |scene| {
        scene.try_get_player(leader)
    })
}

pub(super) fn effect_detach_from_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    detach_hand_effects(vm, |scene| scene.try_get_player(player_id as usize))
}

pub(super) fn effect_detach_from_current_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let leader = vm.vm_context().leader();
    detach_hand_effects(vm, |scene| scene.try_get_player(leader))
}

pub(super) fn effect_attach_to_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, effect_file_str: i32, left: i32);
    let Some(npc_name) = get_str(vm, npc_file_str as usize) else {
        return Pal4FunctionState::Completed;
    };
    attach_hand_effect(vm, effect_file_str, left, |scene| scene.get_npc(&npc_name))
}

pub(super) fn effect_detach_from_npc(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32);
    let Some(npc_name) = get_str(vm, npc_file_str as usize) else {
        return Pal4FunctionState::Completed;
    };
    detach_hand_effects(vm, |scene| scene.get_npc(&npc_name))
}

fn attach_hand_effect(
    vm: &mut ScriptVm<Pal4VmContext>,
    effect_file_str: i32,
    left: i32,
    entity: impl FnOnce(&Pal4Scene) -> Option<ComRc<IEntity>>,
) -> Pal4FunctionState {
    if let Some(name) = get_str(vm, effect_file_str as usize) {
        let context = vm.vm_context();
        let scene = context.scene.borrow();
        if let Some(actor) = entity(&scene) {
            scene.attach_script_hand_effect(&context.loader, &actor, &name, left as u8 != 0);
        }
    }
    Pal4FunctionState::Completed
}

fn detach_hand_effects(
    vm: &ScriptVm<Pal4VmContext>,
    entity: impl FnOnce(&Pal4Scene) -> Option<ComRc<IEntity>>,
) -> Pal4FunctionState {
    let scene = vm.vm_context().scene.borrow();
    if let Some(actor) = entity(&scene) {
        scene.detach_script_hand_effects(&actor);
    }
    Pal4FunctionState::Completed
}

pub(super) fn gob_attach_to_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, object: i32, effect: i32, npc: i32, left: i32);
    let name = get_str(vm, npc as usize);
    attach_gob_hand(vm, object, effect, left, |scene| {
        name.as_deref().and_then(|name| scene.get_npc(name))
    })
}

pub(super) fn gob_detach_from_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc: i32);
    let name = get_str(vm, npc as usize);
    detach_gob_hands(vm, |scene| {
        name.as_deref().and_then(|name| scene.get_npc(name))
    })
}

fn attach_gob_hand(
    vm: &mut ScriptVm<Pal4VmContext>,
    object: i32,
    effect: i32,
    left: i32,
    resolve: impl FnOnce(&Pal4Scene) -> Option<ComRc<IEntity>>,
) -> Pal4FunctionState {
    let (Some(object), Some(effect)) = (get_str(vm, object as usize), get_str(vm, effect as usize))
    else {
        log::warn!("PAL4 GOB hand attachment: invalid object or effect string");
        return Pal4FunctionState::Completed;
    };
    let context = vm.vm_context();
    let scene = context.scene.borrow();
    if let Some(actor) = resolve(&scene) {
        scene.attach_gob_hand(&context.loader, &actor, &object, &effect, left as u8 != 0);
    }
    Pal4FunctionState::Completed
}

fn detach_gob_hands(
    vm: &ScriptVm<Pal4VmContext>,
    resolve: impl FnOnce(&Pal4Scene) -> Option<ComRc<IEntity>>,
) -> Pal4FunctionState {
    let scene = vm.vm_context().scene.borrow();
    if let Some(actor) = resolve(&scene) {
        scene.detach_gob_hands(&actor);
    }
    Pal4FunctionState::Completed
}

pub(super) fn gob_set_position(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, name_str: i32, x: f32, y: f32, z: f32);

    let name = get_str(vm, name_str as usize).unwrap_or_default();
    if !vm
        .vm_context
        .scene
        .borrow_mut()
        .set_object_position(&name, x, y, z)
    {
        log::warn!("giGOBSetPosition: unknown object '{}'", name);
    }
    let entity = vm.vm_context.scene.borrow().get_object(&name);
    if let Some(entity) = entity {
        vm.vm_context.persist_fixed_platform(&entity);
    }
    Pal4FunctionState::Completed
}

pub(super) fn hide_ga_skill_object(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let ctx = &vm.vm_context;
    ctx.scene.borrow_mut().hide_ga_skill_objects(&ctx.session());
    Pal4FunctionState::Completed
}

pub(super) fn show_signpost(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let ctx = &vm.vm_context;
    ctx.scene
        .borrow()
        .show_field_signposts(&ctx.session(), &ctx.loader);
    Pal4FunctionState::Completed
}

pub(super) fn arena_skill_enable(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, enable: i32);
    vm.vm_context
        .session_mut()
        .set_arena_skill_enabled(enable as u8 != 0);
    Pal4FunctionState::Completed
}

pub(super) fn is_night_time(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.set_ret_value(i32::from(vm.vm_context.is_night_time()));
    Pal4FunctionState::Completed
}

pub(super) fn gob_reset(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, name_str: i32);

    let name = get_str(vm, name_str as usize).unwrap_or_default();
    if !vm.vm_context.scene.borrow_mut().reset_object(&name) {
        log::warn!("giGOBReset: unknown object '{}'", name);
        return Pal4FunctionState::Completed;
    }
    let entity = vm.vm_context.scene.borrow().get_object(&name);
    if let Some(entity) = entity {
        vm.vm_context.persist_pickup_reward(&entity);
        vm.vm_context.persist_object_motion(&entity);
        vm.vm_context.persist_fixed_platform(&entity);
    }
    Pal4FunctionState::Completed
}

pub(super) fn enable_shadow(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, enabled: i32);
    vm.vm_context
        .scene
        .borrow()
        .set_party_shadows_enabled(enabled as u8 != 0);
    Pal4FunctionState::Completed
}

pub(super) fn add_round_times(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    if let Err(error) = vm.vm_context().session_mut().increment_completed_rounds() {
        log::error!("giAddRoundTimes: {error:#}");
    }
    Pal4FunctionState::Completed
}

pub(super) fn set_minimap_level(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, level_id: i32);
    let context = vm.vm_context();
    let session = context.session();
    if level_id >= 0
        && session
            .minimap_block(context.loader.vfs())
            .is_some_and(|block| block.available_layer_index(level_id).is_some())
    {
        context.scene.borrow().refresh_authored_minimap_icons();
    }
    session.request_minimap_level(level_id, context.leader_pos());
    Pal4FunctionState::Completed
}

pub(super) fn npc_attach_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    attach_bottom_effect(vm, Pal4Scene::get_npc)
}

pub(super) fn npc_detach_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    detach_bottom_effect(vm, Pal4Scene::get_npc)
}

pub(super) fn mst_attach_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    attach_bottom_effect(vm, Pal4Scene::script_monster_actor)
}

pub(super) fn mst_detach_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    detach_bottom_effect(vm, Pal4Scene::script_monster_actor)
}

fn attach_bottom_effect(
    vm: &mut ScriptVm<Pal4VmContext>,
    resolve: impl FnOnce(&Pal4Scene, &str) -> Option<ComRc<IEntity>>,
) -> Pal4FunctionState {
    as_params!(vm, actor_ref: i32, effect_ref: i32, repeats: i32);
    if let (Some(name), Some(effect)) = (
        get_str(vm, actor_ref as usize),
        get_str(vm, effect_ref as usize),
    ) {
        let context = vm.vm_context();
        let scene = context.scene.borrow();
        if let Some(actor) = resolve(&scene, &name) {
            scene.attach_script_bottom_effect(&context.loader, &actor, &effect, repeats);
        }
    }
    Pal4FunctionState::Completed
}

fn detach_bottom_effect(
    vm: &mut ScriptVm<Pal4VmContext>,
    resolve: impl FnOnce(&Pal4Scene, &str) -> Option<ComRc<IEntity>>,
) -> Pal4FunctionState {
    as_params!(vm, actor_ref: i32);
    if let Some(name) = get_str(vm, actor_ref as usize) {
        let scene = vm.vm_context().scene.borrow();
        if let Some(actor) = resolve(&scene, &name) {
            scene.detach_script_bottom_effect(&actor);
        }
    }
    Pal4FunctionState::Completed
}

pub(super) fn player_hook_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, effect_ref: i32, repeats: i32);
    if let Some(effect) = get_str(vm, effect_ref as usize) {
        let context = vm.vm_context();
        let scene = context.scene.borrow();
        if let Some(actor) = scene.try_get_player(player_id as usize) {
            scene.attach_script_bottom_effect(&context.loader, &actor, &effect, repeats);
        }
    }
    Pal4FunctionState::Completed
}

pub(super) fn player_detach_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    let scene = vm.vm_context().scene.borrow();
    if let Some(actor) = scene.try_get_player(player_id as usize) {
        scene.detach_script_bottom_effect(&actor);
    }
    Pal4FunctionState::Completed
}

pub(super) fn enable_sts(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, sts_id: i32);
    use super::super::repeat_touch::Mode;
    match sts_id {
        1 => vm.vm_context_mut().start_repeat_touch(Mode::Click),
        2 => vm.vm_context_mut().start_repeat_touch(Mode::Damage),
        3 => vm.vm_context_mut().start_repeat_touch(Mode::TimedWalk),
        _ => log::warn!("Unsupported PAL4 special-touch mode {sts_id}"),
    }
    Pal4FunctionState::Completed
}

pub(super) fn object_do_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, object_file_str: i32, action_file_str: i32, play_times: i32, sync: i32);
    let object = get_str(vm, object_file_str as usize).unwrap_or_default();
    let action = get_str(vm, action_file_str as usize).unwrap_or_default();
    let Some(entity) = vm.vm_context.object_do_action(&object, &action, play_times) else {
        return Pal4FunctionState::Completed;
    };
    let Some(interrupted) = vm
        .vm_context
        .replace_object_action_wait(object, sync as u8 != 0)
    else {
        return Pal4FunctionState::Completed;
    };

    let finite = play_times > 0 || play_times == -1;
    Pal4FunctionState::Yield(Box::new(move |vm, _| {
        if interrupted.get()
            || (finite
                && (Pal4VmContext::object_act_completed(&entity)
                    || vm.vm_context.object_action_owner_removed(&entity)))
        {
            ContinuationState::Completed
        } else {
            ContinuationState::Loop
        }
    }))
}

pub(super) fn obj_blend_out(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    obj_blend(vm, true)
}

pub(super) fn obj_blend_in(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    obj_blend(vm, false)
}

fn obj_blend(vm: &mut ScriptVm<Pal4VmContext>, out: bool) -> Pal4FunctionState {
    as_params!(vm, obj_file_str: i32, duration: f32, wait: i32);
    let name = get_str(vm, obj_file_str as usize).unwrap_or_default();
    let completed = vm.vm_context.blend_object(&name, duration, out);
    super::actor::wait_actor_task(completed, wait)
}

pub(super) fn mst_blend_out(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    mst_blend(vm, false)
}

pub(super) fn mst_blend_in(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    mst_blend(vm, true)
}

fn mst_blend(vm: &mut ScriptVm<Pal4VmContext>, visible: bool) -> Pal4FunctionState {
    as_params!(vm, mst_file_str: i32, duration: f32, sync: i32);
    let completed = get_str(vm, mst_file_str as usize)
        .and_then(|name| vm.vm_context.blend_monster(&name, duration, visible));
    super::actor::wait_actor_task(completed, sync)
}

pub(super) fn gob_movment(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, name_str: i32, duration: f32, x: f32, y: f32, z: f32, wait: i32);

    let name = get_str(vm, name_str as usize).unwrap_or_default();
    let Some(completed) = vm
        .vm_context
        .move_script_object(&name, duration, Vec3::new(x, y, z))
    else {
        log::debug!("giGOBMovment: inactive/missing object or invalid motion '{name}'");
        return Pal4FunctionState::Completed;
    };
    if wait == 0 {
        Pal4FunctionState::Completed
    } else {
        Pal4FunctionState::Yield(Box::new(move |_, _| {
            if completed.get() {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    }
}

/// Executes a function inside PAL4's `worldMap.csb` (`"init"` or a destination
/// callback like `"Q02"`) against a snapshot of the live `script_globals` array,
/// capturing `giWorldMapSetState` visibility calls and any `giArenaLoad` target.
pub fn eval_world_map_script(
    module: Rc<RefCell<crate::scripting::angelscript::ScriptModule>>,
    fn_name: &str,
    globals: &[u32],
) -> (Vec<(String, i32)>, Option<(String, String)>) {
    use crate::scripting::angelscript::{
        GlobalFunctionState, ScriptGlobalContext, ScriptGlobalFunction, ScriptVm,
    };
    struct WorldMapEvalCtx {
        states: Vec<(String, i32)>,
        destination: Option<(String, String)>,
    }
    fn eval_get_str(vm: &mut ScriptVm<WorldMapEvalCtx>, idx: usize) -> Option<String> {
        let resolved = vm.resolve_object_index(idx as u32)?;
        vm.get_object(resolved).cloned()
    }
    let template = create_context();
    let mut ctx = ScriptGlobalContext::new();
    let base_len = ctx.functions().len();
    for f in template.functions().iter().skip(base_len) {
        let name = f.name.as_str();
        if name == "giWorldMapSetState" {
            ctx.register_function(ScriptGlobalFunction::new(
                "giWorldMapSetState",
                Box::new(|_, vm: &mut ScriptVm<WorldMapEvalCtx>| {
                    as_params!(vm, name_str: i32, state_id: i32);
                    if let Some(name) = eval_get_str(vm, name_str as usize) {
                        vm.vm_context.states.push((name, state_id));
                    }
                    GlobalFunctionState::Completed
                }),
            ));
        } else if name == "giArenaLoad" {
            ctx.register_function(ScriptGlobalFunction::new(
                "giArenaLoad",
                Box::new(|_, vm: &mut ScriptVm<WorldMapEvalCtx>| {
                    as_params!(vm, scene_str: i32, block_str: i32, _data: i32, _show_loading: i32);
                    let scene = eval_get_str(vm, scene_str as usize).unwrap_or_default();
                    let block = eval_get_str(vm, block_str as usize).unwrap_or_default();
                    if !scene.is_empty() {
                        vm.vm_context.destination = Some((scene, block));
                    }
                    GlobalFunctionState::Completed
                }),
            ));
        } else {
            ctx.register_function(ScriptGlobalFunction::new(
                name,
                Box::new(|_, _| GlobalFunctionState::Completed),
            ));
        }
    }
    ctx.restore_globals(globals);
    let g = Rc::new(RefCell::new(ctx));
    let mut sub_vm = ScriptVm::new_idle(
        g,
        WorldMapEvalCtx {
            states: Vec::new(),
            destination: None,
        },
    );
    if !module
        .borrow()
        .functions
        .iter()
        .any(|f| f.name.as_str() == fn_name)
    {
        return (Vec::new(), None);
    }
    sub_vm.set_function_by_name2(module, fn_name);
    for _ in 0..512 {
        if sub_vm.is_idle() {
            break;
        }
        sub_vm.execute(0.0);
    }
    (sub_vm.vm_context.states, sub_vm.vm_context.destination)
}

fn open_world_map(vm: &ScriptVm<Pal4VmContext>, module: Option<Rc<RefCell<ScriptModule>>>) {
    vm.vm_context.session().open_world_map();
    if let Some(module) = module {
        let globals = vm.g.borrow().globals_snapshot();
        let (states, _) = eval_world_map_script(module, "init", &globals);
        let session = vm.vm_context.session();
        for (name, state) in states {
            session.set_world_map_state(&name, state);
        }
    }
}

pub(super) fn show_world_map(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let world_map_module = match vm.vm_context.loader.load_script_module("worldMap") {
        Ok(module) => Some(module),
        Err(error) => {
            log::warn!("giShowWorldMap: cannot load worldMap script: {error:#}");
            None
        }
    };
    open_world_map(vm, world_map_module.clone());

    enum WorldMapPhase {
        WaitChoice,
        WaitLoad {
            baseline: u64,
            scene: String,
            block: String,
        },
    }

    let mut phase = WorldMapPhase::WaitChoice;
    Pal4FunctionState::Yield(Box::new(move |vm, _delta_sec| {
        loop {
            match &phase {
                WorldMapPhase::WaitChoice => {
                    let choice = vm.vm_context.session().take_world_map_choice();
                    let Some((scene, block)) = choice else {
                        let callback = vm.vm_context.session().take_world_map_callback();
                        if let Some(callback) = callback {
                            if let Some(module) = &world_map_module
                                && let Some(index) = module
                                    .borrow()
                                    .functions
                                    .iter()
                                    .position(|f| f.name == callback)
                            {
                                // Keep the post-load instructions on the live VM.
                                vm.set_function(module.clone(), index);
                                return ContinuationState::Completed;
                            }
                            log::warn!("giShowWorldMap: missing destination callback {callback:?}");
                            open_world_map(vm, world_map_module.clone());
                        }
                        return ContinuationState::Loop;
                    };
                    // Explicit agent destinations do not select a stock callback.
                    let baseline = vm.vm_context.session().deferred_load_generation();
                    vm.vm_context
                        .session()
                        .request_scene_load(PendingSceneLoad {
                            scene: scene.clone(),
                            block: block.clone(),
                            ..Default::default()
                        });
                    phase = WorldMapPhase::WaitLoad {
                        baseline,
                        scene,
                        block,
                    };
                    // Fall through to the next match iteration so we
                    // observe the deferred-load generation right
                    // away (cheap; just one Cell read).
                    continue;
                }
                WorldMapPhase::WaitLoad {
                    baseline,
                    scene,
                    block,
                } => {
                    if vm.vm_context.session().deferred_load_generation() == *baseline {
                        return ContinuationState::Loop;
                    }
                    if !vm.vm_context.session().last_deferred_load_succeeded() {
                        log::error!(
                            "giShowWorldMap: deferred load_scene failed for \
                             scene='{}' block='{}'; aborting current script.",
                            scene,
                            block
                        );
                        vm.abort_script();
                        return ContinuationState::Completed;
                    }
                    let module = vm.vm_context.scene.borrow().module.clone().unwrap();
                    set_block_init_function(vm, module, scene, block, "");
                    return ContinuationState::Completed;
                }
            }
        }
    }))
}

pub(super) fn gob_scale(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, name_str: i32, scale: f32, duration: f32, sync: i32);

    let name = get_str(vm, name_str as usize).unwrap_or_default();
    let completed = vm.vm_context.start_gob_scale(&name, scale, duration);
    super::actor::wait_actor_task(completed, sync)
}
