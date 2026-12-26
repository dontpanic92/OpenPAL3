//! PAL5 Lua command bridge: `extern "C-unwind"` trampolines, namespaced
//! registration, the dispatch harness, and the `__pal5_load`/
//! `__pal5_done` engine hooks.
//!
//! PAL5's script API is table-namespaced (`global.Wait`, `npc.Create`,
//! …) and coroutine-driven (`global.Wait` / `WaitForCameraLerp` yield
//! the script thread). Because Lua 5.1 cannot `yield` across a C-call
//! boundary, `Include`/`CallScript` are implemented in the Lua harness
//! (so the dispatched script's inner `Wait` stays a pure Lua→Lua call),
//! and only the leaf commands are C functions.

use std::cell::RefCell;

use super::context::Pal5ScriptContext;
use super::lua51::{Lua51Vm, ffi, ffi::lua_State};

/// Lua dispatch harness. Loaded first, before `NewGame`. `global` (and
/// the other namespace tables) already exist here because the C command
/// registration created them. `__pal5_load` returns the loaded script's
/// entry function (or nil). The dispatcher runs queued calls in Lua
/// so the inner `Wait` can yield.
const HARNESS: &str = r#"
local function cutscene_skipping()
  return __pal5_cutscene_skipping and __pal5_cutscene_skipping()
end

function __pal5_run_entry(fn, ...)
  return fn(...)
end

function global.Include(id)
  __pal5_load(id)
end

local function call_script(id, is_call)
  local f = __pal5_load(id)
  if f then
    if is_call then return __pal5_run_entry(f, __pal5_take_script_param()) end
    return __pal5_run_entry(f)
  end
end

function __pal5_call_script(id)
  return call_script(id, true)
end

function global.CallScript(id)
  __pal5_defer_call(id)
end

local raw_pal5_dialog = ui.Dialog
local raw_pal5_timed_dialog = ui.Dialog_t
local function wait_for_dialog()
  while not cutscene_skipping() and __pal5_dialog_open() == 1 do
    global.Wait(0.05)
  end
end

function ui.Dialog(a, b, c, d, e, f)
  raw_pal5_dialog(a, b, c, d, e, f)
  wait_for_dialog()
end

function ui.Dialog_t(a, b, c, d, e, f, seconds)
  raw_pal5_timed_dialog(a, b, c, d, e, f, seconds or 0)
  wait_for_dialog()
end

local raw_battle_begin = battle.Begin
function battle.Begin(map_id, team_id)
  raw_battle_begin(map_id, team_id)
  global.Wait(0)
end

local function wait_for_npc_pos(handle, x, y, z)
  while not cutscene_skipping() and __pal5_npc_at(handle, x, y, z) == 0 do global.Wait(0.05) end
end

function global.WaitForNpcPos(handle, x, z)
  wait_for_npc_pos(handle, x, nil, z)
end

function global.WaitForNpcPos3D(handle, x, y, z)
  wait_for_npc_pos(handle, x, y, z)
end

local function movement_wait_requested(wait)
  return wait ~= nil and math.modf(wait) ~= 0
end

if npc.__MoveBackTo then
  local function with_xz_wait(start_move)
    return function(handle, x, z, wait)
      local should_wait = movement_wait_requested(wait)
      if start_move(handle, x, z) == 1 and should_wait then
        wait_for_npc_pos(math.modf(handle), math.modf(x), nil, (math.modf(z)))
      end
    end
  end

  npc.MoveTo = with_xz_wait(npc.__MoveTo)
  npc.RunTo = with_xz_wait(npc.__RunTo)
  npc.MoveBackTo = with_xz_wait(npc.__MoveBackTo)
  npc.DashTo = with_xz_wait(npc.__DashTo)

  local raw_float_to = npc.__FloatTo
  function npc.FloatTo(handle, x, y, z, wait)
    local should_wait = movement_wait_requested(wait)
    if raw_float_to(handle, x, y, z) == 1 and should_wait then
      wait_for_npc_pos(math.modf(handle), math.modf(x), math.modf(y), (math.modf(z)))
    end
  end
end

function global.WaitForNpcAnim(handle, animation)
  while not cutscene_skipping() and __pal5_npc_anim_done(handle) == 0 do global.Wait(0.05) end
end

function global.WaitForNpcTurn(handle)
  while not cutscene_skipping() and __pal5_npc_turn_done(handle) == 0 do global.Wait(0.05) end
end

local raw_npc_set_appear = npc.SetAppear
local npc_disappear_done = npc.__DisappearDone
function global.WaitForNpcDisappear(handle)
  while not cutscene_skipping() and npc_disappear_done(handle) == 0 do global.Wait(0.05) end
end

function npc.SetAppear(handle, mode, wait)
  if raw_npc_set_appear(handle, mode, wait or 0) == 1 then
    global.WaitForNpcDisappear(handle)
  end
end

local raw_head_rot = npc.SetHeadRot
local raw_head_rot_to = npc.SetHeadRotTo
local head_turn_done = npc.__HeadTurnDone
local function wait_for_head_turn(handle, wait)
  if wait and wait ~= 0 then
    while not cutscene_skipping() and head_turn_done(handle) == 0 do global.Wait(0.05) end
  end
end

function npc.SetHeadRot(handle, x, y, wait, speed)
  raw_head_rot(handle, x, y, speed or 100)
  wait_for_head_turn(handle, wait)
end

function npc.SetHeadRotTo(handle, target, wait, speed)
  raw_head_rot_to(handle, target, speed or 100)
  wait_for_head_turn(handle, wait)
end

local function wait_for_player_pos(x, z)
  while not cutscene_skipping() and __pal5_player_at(x, z) == 0 do global.Wait(0.05) end
end
global.WaitForPlayerPos = wait_for_player_pos

if player.__MoveBackTo then
  local function with_player_wait(start_move)
    return function(x, z, wait)
      local should_wait = movement_wait_requested(wait)
      start_move(x, z)
      if should_wait then
        wait_for_player_pos(math.modf(x), (math.modf(z)))
      end
    end
  end

  player.MoveTo = with_player_wait(player.__MoveTo)
  player.MoveBackTo = with_player_wait(player.__MoveBackTo)
end

function global.WaitForCgEnd()
  while not cutscene_skipping() and __pal5_movie_playing() == 1 do global.Wait(0.05) end
end

function global.WaitForCameraLerp()
  while not cutscene_skipping() and __pal5_camera_lerp_done() == 0 do global.Wait(0.05) end
end

local raw_map_change = map.Change
function map.Change(variant, map_id)
  local script_id = raw_map_change(variant, map_id)
  if script_id and script_id > 0 then
    call_script(script_id)
  end
end

function __pal5_loop()
  if __pal5_reset_cutscene_queue then __pal5_reset_cutscene_queue() end
  while true do
    local next_id, is_call = __pal5_poll_script()
    if next_id and next_id > 0 then
      __pal5_set_script_active(1)
      call_script(next_id, is_call)
      __pal5_set_script_active(0)
    else
      global.Wait(0)
    end
  end
end

local raw_show_model_dialog = ui.ShowModelDlg
function ui.ShowModelDlg()
  raw_show_model_dialog()
  global.Wait(0)
end

local raw_show_pic_dialog = ui.ShowPicDlg
function ui.ShowPicDlg(picture, caption)
  raw_show_pic_dialog(picture, caption)
  global.Wait(0)
end

local raw_show_help_dialog = ui.ShowHelpDlg
function ui.ShowHelpDlg(id)
  raw_show_help_dialog(id)
  global.Wait(0)
end

function __pal5_main()
  __pal5_set_script_active(1)
  __pal5_run_entry(NewGame)
  __pal5_set_script_active(0)
  __pal5_loop()
end
"#;

macro_rules! borrow_ctx {
    ($state:ident) => {{
        let v = ffi::lua_touserdata($state, ffi::CONTEXT_UPVALUE);
        &*(v as *const RefCell<Pal5ScriptContext>)
    }};
}

/// Register a namespaced command that maps to a `Pal5ScriptContext`
/// method. Two arms: void (`cmd!(vm, "ns", "Name", rust_fn, a: number)`)
/// and numeric-return (`cmd!(vm, "ns", "Name", rust_fn, ... -> num)`).
macro_rules! cmd {
    ($vm:ident, $ns:expr, $lua:expr, $rust:ident $(, $p:ident : $t:ident)*) => {
        paste::paste! {
            extern "C-unwind" fn [<__pal5_ $rust>](state: *mut lua_State) -> i32 {
                unsafe {
                    let context = borrow_ctx!(state);
                    $(
                        let $p = ffi::[<lua_to $t>](state, 1);
                        ffi::lua_remove(state, 1);
                    )*
                    context.borrow_mut().$rust($($p),*);
                }
                0
            }
            $vm.register_namespaced($ns, $lua, [<__pal5_ $rust>]);
        }
    };
    ($vm:ident, $ns:expr, $lua:expr, $rust:ident $(, $p:ident : $t:ident)* => num) => {
        paste::paste! {
            extern "C-unwind" fn [<__pal5_ $rust>](state: *mut lua_State) -> i32 {
                unsafe {
                    let context = borrow_ctx!(state);
                    $(
                        let $p = ffi::[<lua_to $t>](state, 1);
                        ffi::lua_remove(state, 1);
                    )*
                    let ret = context.borrow_mut().$rust($($p),*);
                    ffi::lua_pushnumber(state, ret);
                }
                1
            }
            $vm.register_namespaced($ns, $lua, [<__pal5_ $rust>]);
        }
    };
}

extern "C-unwind" fn pal5_noop(_state: *mut lua_State) -> i32 {
    0
}

fn register_map_wave_commands<T>(vm: &Lua51Vm<T>) {
    // Both retail exports are immediate no-ops, not deferred commands.
    vm.register_namespaced("map", "StartWave", pal5_noop);
    vm.register_namespaced("map", "EndWave", pal5_noop);
}

extern "C-unwind" fn pal5q_is_waiting(state: *mut lua_State) -> i32 {
    // Retail tests the address of the wait structure, not its contents.
    unsafe { ffi::lua_pushnumber(state, 1.0) };
    1
}

extern "C-unwind" fn pal5_is_dlc_actived(state: *mut lua_State) -> i32 {
    unsafe { ffi::lua_pushnumber(state, 1.0) };
    1
}

extern "C-unwind" fn pal5_get_item_name(state: *mut lua_State) -> i32 {
    unsafe {
        let id = ffi::lua_tonumber(state, 1).trunc();
        let context = borrow_ctx!(state).borrow();
        let name = (f64::from(i32::MIN)..=f64::from(i32::MAX))
            .contains(&id)
            .then(|| context.asset_loader().item_name_gbk(id as i32))
            .flatten();
        if let Some(name) = name {
            ffi::lua_pushlstring(state, name.as_ptr().cast(), name.len());
        } else {
            log::warn!("PAL5: global.GetItemName could not find item {id}");
            ffi::lua_pushnil(state);
        }
    }
    1
}

extern "C-unwind" fn pal5_npc_get_monster_pic(state: *mut lua_State) -> i32 {
    unsafe {
        let template = ffi::lua_tonumber(state, 1);
        let context = borrow_ctx!(state).borrow();
        if let Some(portrait) = context.npc_get_monster_pic(template) {
            ffi::lua_pushnumber(state, f64::from(portrait));
        } else {
            ffi::lua_pushnil(state);
        }
    }
    1
}

extern "C-unwind" fn pal5q_play_music(state: *mut lua_State) -> i32 {
    unsafe {
        borrow_ctx!(state).borrow_mut().play_script_music(
            ffi::lua_tonumber(state, 1),
            ffi::lua_tonumber(state, 2),
            ffi::lua_tonumber(state, 3),
        );
    }
    0
}

extern "C-unwind" fn pal5q_set_dialog_head_size(state: *mut lua_State) -> i32 {
    unsafe {
        let count = ffi::lua_gettop(state);
        if matches!(count, 1 | 2) {
            let first = ffi::lua_tonumber(state, 1);
            let height = (count == 2).then(|| ffi::lua_tonumber(state, 2));
            borrow_ctx!(state)
                .borrow_mut()
                .ui_set_dialog_head_size(first, height);
        }
    }
    0
}

extern "C-unwind" fn pal5q_music_fade<const FADE_IN: bool>(state: *mut lua_State) -> i32 {
    unsafe {
        let percent = |index, default| {
            if ffi::lua_type(state, index) <= ffi::LUA_TNIL {
                default
            } else {
                ffi::lua_tonumber(state, index)
            }
        };
        let (from, to) = if FADE_IN { (0.0, 100.0) } else { (100.0, 0.0) };
        borrow_ctx!(state).borrow_mut().start_music_fade(
            ffi::lua_tonumber(state, 1),
            percent(2, from),
            percent(3, to),
            true,
        );
    }
    0
}

extern "C-unwind" fn pal5_defer_call(state: *mut lua_State) -> i32 {
    unsafe {
        let id = ffi::lua_tonumber(state, 1) as u32;
        borrow_ctx!(state).borrow_mut().defer_script_call(id);
    }
    0
}

extern "C-unwind" fn pal5_cutscene_skipping(state: *mut lua_State) -> i32 {
    unsafe {
        let skipping = borrow_ctx!(state).borrow().cutscene_skipping();
        ffi::lua_pushboolean(state, i32::from(skipping));
    }
    1
}

extern "C-unwind" fn pal5_end_cutscene_skip(state: *mut lua_State) -> i32 {
    unsafe { borrow_ctx!(state).borrow_mut().end_cutscene_skip() };
    0
}

extern "C-unwind" fn pal5_commit_script_state(state: *mut lua_State) -> i32 {
    unsafe { borrow_ctx!(state).borrow_mut().commit_script_state() };
    0
}

/// `global.Wait(sec)` — yields `sec` to the driver as the sleep time.
extern "C-unwind" fn pal5_wait(state: *mut lua_State) -> i32 {
    unsafe {
        let delay = ffi::lua_tonumber(state, 1);
        ffi::lua_remove(state, 1);
        ffi::lua_pushnumber(state, delay);
        ffi::lua_yield(state, 1)
    }
}

/// `global.WaitForCameraLerp()` — yields the remaining camera-lerp time.
extern "C-unwind" fn pal5_wait_camera_lerp(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let remaining = context.borrow().camera_lerp_remaining();
        ffi::lua_pushnumber(state, remaining as f64);
        ffi::lua_yield(state, 1)
    }
}

/// `__pal5_done()` — flags the story as finished (the coroutine returns
/// right after, so it is never resumed again).
extern "C-unwind" fn pal5_done(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        context.borrow_mut().mark_finished();
    }
    0
}

extern "C-unwind" fn pal5_dialog_open(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        ffi::lua_pushnumber(
            state,
            context.borrow().dialog_text().is_some() as i32 as f64,
        );
    }
    1
}

extern "C-unwind" fn pal5_movie_playing(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        ffi::lua_pushnumber(state, context.borrow().is_movie_playing() as i32 as f64);
    }
    1
}

extern "C-unwind" fn pal5_npc_at(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let handle = ffi::lua_tonumber(state, 1);
        let x = ffi::lua_tonumber(state, 2);
        let y = (ffi::lua_isnumber(state, 3) != 0).then(|| ffi::lua_tonumber(state, 3));
        let z = ffi::lua_tonumber(state, 4);
        ffi::lua_settop(state, 0);
        let matches = context.borrow().npc_at(handle, x, y, z);
        ffi::lua_pushnumber(state, matches as i32 as f64);
    }
    1
}

extern "C-unwind" fn pal5_npc_anim_done(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let handle = ffi::lua_tonumber(state, 1);
        ffi::lua_settop(state, 0);
        ffi::lua_pushnumber(
            state,
            context.borrow().npc_animation_done(handle) as i32 as f64,
        );
    }
    1
}

extern "C-unwind" fn pal5_npc_turn_done(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let handle = ffi::lua_tonumber(state, 1);
        ffi::lua_settop(state, 0);
        ffi::lua_pushnumber(state, context.borrow().npc_turn_done(handle) as i32 as f64);
    }
    1
}

extern "C-unwind" fn pal5_player_at(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let x = ffi::lua_tonumber(state, 1);
        let z = ffi::lua_tonumber(state, 2);
        ffi::lua_settop(state, 0);
        ffi::lua_pushnumber(state, context.borrow().player_at(x, z) as i32 as f64);
    }
    1
}

extern "C-unwind" fn pal5_camera_lerp_done(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        ffi::lua_settop(state, 0);
        ffi::lua_pushnumber(state, context.borrow().camera_lerp_done() as i32 as f64);
    }
    1
}

extern "C-unwind" fn pal5_poll_script(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let (next, is_call) = context
            .borrow_mut()
            .take_pending_script()
            .unwrap_or((0, false));
        ffi::lua_settop(state, 0);
        ffi::lua_pushnumber(state, next as f64);
        ffi::lua_pushboolean(state, i32::from(is_call));
    }
    2
}

extern "C-unwind" fn pal5_take_script_param(state: *mut lua_State) -> i32 {
    unsafe {
        match borrow_ctx!(state).borrow_mut().take_script_param() {
            Some(value) => {
                ffi::lua_pushnumber(state, f64::from(value));
                1
            }
            None => 0,
        }
    }
}

extern "C-unwind" fn pal5_set_script_active(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let active = ffi::lua_tonumber(state, 1) != 0.0;
        ffi::lua_settop(state, 0);
        context.borrow_mut().set_script_active(active);
    }
    0
}

extern "C-unwind" fn pal5_player_get_weapon_model_id(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let role_id = ffi::lua_tonumber(state, 1) as i32;
        let [first, second] = context.borrow().player_weapon_models(role_id);
        ffi::lua_settop(state, 0);
        ffi::lua_pushnumber(state, f64::from(first));
        ffi::lua_pushnumber(state, f64::from(second));
    }
    2
}

extern "C-unwind" fn pal5_player_add(state: *mut lua_State) -> i32 {
    unsafe {
        borrow_ctx!(state).borrow_mut().player_add_pal5(
            ffi::lua_tonumber(state, 1),
            ffi::lua_tonumber(state, 2),
            ffi::lua_tonumber(state, 3),
        );
    }
    0
}

extern "C-unwind" fn pal5_player_get_pos(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let role_id = ffi::lua_tonumber(state, 1);
        let (x, y, z) = context.borrow().player_get_pos(role_id);
        ffi::lua_settop(state, 0);
        ffi::lua_pushnumber(state, x);
        ffi::lua_pushnumber(state, y);
        ffi::lua_pushnumber(state, z);
    }
    3
}

extern "C-unwind" fn pal5_npc_get_at(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let handle = ffi::lua_tonumber(state, 1);
        let (dx, dz) = context.borrow().npc_get_at(handle);
        ffi::lua_settop(state, 0);
        ffi::lua_pushnumber(state, dx);
        ffi::lua_pushnumber(state, dz);
    }
    2
}

extern "C-unwind" fn pal5_npc_get_pos(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let handle = ffi::lua_tonumber(state, 1);
        let pos = context.borrow().npc_get_pos(handle);
        ffi::lua_pushnumber(state, f64::from(pos.x.trunc()));
        ffi::lua_pushnumber(state, f64::from(pos.y.trunc()));
        ffi::lua_pushnumber(state, f64::from(pos.z.trunc()));
    }
    3
}

extern "C-unwind" fn pal5_player_get_at(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let (x, z) = context.borrow().player_get_at();
        ffi::lua_pushnumber(state, x);
        ffi::lua_pushnumber(state, z);
    }
    2
}

extern "C-unwind" fn pal5_ui_popo_choose(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let top = ffi::lua_gettop(state);
        let prompt_id = ffi::lua_tonumber(state, 1) as i32;
        let flag_id = ffi::lua_tonumber(state, 2) as i32;
        let callback_script_id = ffi::lua_tonumber(state, 3).max(0.0) as u32;
        let count = ffi::lua_tonumber(state, 4).max(0.0) as i32;
        let mut opt_ids = Vec::new();
        let max_arg = (4 + count).min(top);
        for idx in 5..=max_arg {
            opt_ids.push(ffi::lua_tonumber(state, idx) as i32);
        }
        ffi::lua_settop(state, 0);
        context
            .borrow_mut()
            .ui_popo_choose(prompt_id, flag_id, callback_script_id, &opt_ids);
    }
    0
}

extern "C-unwind" fn pal5_battle_begin(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let battle_map_id = ffi::lua_tonumber(state, 1);
        let team_id = ffi::lua_tonumber(state, 2);
        ffi::lua_settop(state, 0);
        context.borrow_mut().battle_begin(battle_map_id, team_id);
    }
    0
}

/// `__pal5_load(id)` — resolve, read (auto-decrypt) and execute a script
/// by id so its functions are defined on the shared state, then push and
/// return its entry function (or nil). Used by the harness'
/// `Include`/`CallScript`.
extern "C-unwind" fn pal5_load(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let id = ffi::lua_tonumber(state, 1) as u32;
        ffi::lua_remove(state, 1);

        let loaded = {
            let c = context.borrow();
            c.script_index().load_source(c.asset_loader().vfs(), id)
        };
        let (name, source) = match loaded {
            Ok(x) => x,
            Err(e) => {
                log::error!("PAL5: __pal5_load({}) failed: {}", id, e);
                ffi::lua_pushnil(state);
                return 1;
            }
        };

        let cname = std::ffi::CString::new(name.clone()).unwrap();
        let chunk_name = std::ffi::CString::new(format!("script:{}", name)).unwrap();
        let status = ffi::luaL_loadbuffer(
            state,
            source.as_ptr().cast(),
            source.len(),
            chunk_name.as_ptr(),
        );
        if status != 0 {
            log::error!("PAL5: compile {name}: {}", ffi::take_error(state, status));
            ffi::lua_pushnil(state);
            return 1;
        }
        // Execute the chunk to define its functions (no yield here).
        let status = ffi::lua_pcall(state, 0, 0, 0);
        if status != 0 {
            log::error!("PAL5: execute {name}: {}", ffi::take_error(state, status));
            ffi::lua_pushnil(state);
            return 1;
        }

        // Push the entry function (file stem); nil if there is none
        // (e.g. the `macro` include defines many helpers, no `macro()`).
        ffi::get_global(state, cname.as_ptr());
        if ffi::lua_type(state, -1) != ffi::LUA_TFUNCTION {
            ffi::lua_settop(state, -2);
            ffi::lua_pushnil(state);
        }
        1
    }
}

/// Build the PAL5 VM: register every first-segment command (essentials
/// real, the rest logged stubs), then load the dispatch harness. The
/// caller loads `NewGame` and sets `__pal5_main` as the entry.
pub(super) fn create_lua_vm(
    context: std::rc::Rc<RefCell<Pal5ScriptContext>>,
    interactive: bool,
) -> anyhow::Result<Lua51Vm<Pal5ScriptContext>> {
    let prequel = context.borrow().game() == shared::GameType::PAL5Q;
    let vm = Lua51Vm::create(context)?;

    // Engine hooks used by the harness.
    vm.register("__pal5_load", pal5_load);
    vm.register("__pal5_defer_call", pal5_defer_call);
    vm.register("__pal5_done", pal5_done);
    vm.register("__pal5_dialog_open", pal5_dialog_open);
    vm.register("__pal5_movie_playing", pal5_movie_playing);
    vm.register("__pal5_npc_at", pal5_npc_at);
    vm.register("__pal5_npc_anim_done", pal5_npc_anim_done);
    vm.register("__pal5_npc_turn_done", pal5_npc_turn_done);
    vm.register("__pal5_player_at", pal5_player_at);
    vm.register("__pal5_camera_lerp_done", pal5_camera_lerp_done);
    vm.register("__pal5_poll_script", pal5_poll_script);
    vm.register("__pal5_take_script_param", pal5_take_script_param);
    vm.register("__pal5_set_script_active", pal5_set_script_active);

    // Coroutine yields.
    vm.register_namespaced("global", "Wait", pal5_wait);
    vm.register_namespaced("global", "WaitForCameraLerp", pal5_wait_camera_lerp);

    // ---- global ----
    cmd!(vm, "global", "Print", global_print, t: string);
    cmd!(vm, "global", "BeginScene", global_begin_scene);
    cmd!(vm, "global", "EndScene", global_end_scene);
    cmd!(vm, "global", "SetMotionSpeed", global_set_motion_speed, speed: number);
    cmd!(vm, "global", "SetWideScreen", global_set_wide_screen, a: number);
    cmd!(vm, "global", "EnableSkipDialog", global_enable_skip_dialog, enabled: number);
    if prequel {
        vm.register_namespaced("global", "PlayMusic", pal5q_play_music);
    } else {
        cmd!(vm, "global", "PlayMusic", global_play_music, id: number, volume: number);
    }
    cmd!(vm, "global", "GetMusicID", global_get_music_id => num);
    cmd!(vm, "global", "GetMonsterPicID", global_get_monster_pic_id, handle: number => num);
    vm.register_namespaced("global", "GetItemName", pal5_get_item_name);
    cmd!(vm, "global", "PushParam", global_push_param, value: number);
    cmd!(vm, "global", "GetGameStat", global_get_game_stat => num);
    cmd!(vm, "global", "GetGameMode", global_get_game_mode => num);
    vm.register_namespaced("global", "IsDLCActived", pal5_is_dlc_actived);
    cmd!(vm, "global", "Restart", global_restart);
    if prequel {
        cmd!(vm, "global", "GetGameCycle", global_get_game_cycle => num);
        vm.register_namespaced("global", "IsWaiting", pal5q_is_waiting);
        cmd!(vm, "global", "SetGameCycle", global_set_game_cycle, cycle: number);
    }
    cmd!(vm, "global", "AddTimer", global_add_timer, delay: number, script: number);
    cmd!(vm, "global", "ClearTimer", global_clear_timer);
    if prequel {
        cmd!(vm, "global", "PauseTimer", global_pause_timer, paused: number);
    }
    if prequel {
        vm.register_namespaced("global", "MusicFadeIn", pal5q_music_fade::<true>);
        vm.register_namespaced("global", "MusicFadeOut", pal5q_music_fade::<false>);
    } else {
        cmd!(vm, "global", "MusicFadeIn", global_music_fade_in, ms: number);
        cmd!(vm, "global", "MusicFadeOut", global_music_fade_out, ms: number);
    }
    cmd!(vm, "global", "PlaySound", global_play_sound, a: number, b: number);
    cmd!(vm, "global", "SetSoundVolume", global_set_sound_volume, volume: number);
    cmd!(vm, "global", "PlaySoundLoop", global_play_sound_loop, id: number, volume: number);
    cmd!(vm, "global", "StopLastSound", global_stop_last_sound);
    if prequel {
        cmd!(
            vm,
            "global",
            "StopLastLoopSound",
            global_stop_last_loop_sound
        );
    }
    cmd!(vm, "global", "PlayCg", global_play_cg, a: number);
    cmd!(vm, "global", "CreateSE", global_create_se, id: number, x: number, y: number, z: number);
    cmd!(vm, "global", "CreateSERot", global_create_se_rot, id: number, x: number, y: number, z: number, rot: number);
    cmd!(vm, "global", "ClearSE", global_clear_se);

    // ---- flag ----
    cmd!(vm, "flag", "SetValue", flag_set_value, a: number, b: number);
    cmd!(vm, "flag", "GetValue", flag_get_value, a: number => num);

    // ---- player ----
    cmd!(vm, "player", "Create", player_create, a: number, b: number, c: number);
    if prequel {
        cmd!(vm, "player", "Add", player_add, a: number);
    } else {
        vm.register_namespaced("player", "Add", pal5_player_add);
        cmd!(vm, "player", "Destroy", player_destroy_pal5, role: number);
    }
    cmd!(vm, "player", "SetPos", player_set_scripted_pos, a: number, b: number);
    if prequel {
        cmd!(vm, "player", "SetAt", player_set_leader_at, dx: number, dz: number);
    } else {
        cmd!(vm, "player", "SetAt", player_set_at, a: number, b: number, c: number);
    }
    cmd!(vm, "player", "SetAtPos", player_set_at_pos, a: number, b: number, c: number);
    cmd!(vm, "player", "Control", player_control, a: number);
    cmd!(vm, "player", "Stop", player_stop);
    cmd!(vm, "player", "AttachNpc", player_attach_npc, handle: number);
    cmd!(vm, "player", "DetachNpc", player_detach_npc);
    cmd!(vm, "player", "IsArrive", player_is_arrive, x: number, z: number => num);
    if prequel {
        cmd!(vm, "player", "__MoveTo", player_move_to, x: number, z: number);
        cmd!(vm, "player", "__MoveBackTo", player_move_leader_back_to, x: number, z: number);
    } else {
        cmd!(vm, "player", "MoveTo", player_move_to, x: number, z: number);
        cmd!(vm, "player", "MoveBackTo", player_move_back_to, role: number, x: number, z: number);
    }
    cmd!(vm, "player", "SetMoveMode", player_set_move_mode, mode: number);
    cmd!(vm, "player", "SetSpeed", player_set_speed, role: number, speed: number);
    vm.register_namespaced("player", "GetPos", pal5_player_get_pos);
    if prequel {
        vm.register_namespaced("player", "GetAt", pal5_player_get_at);
    }
    cmd!(vm, "player", "GetLevel", player_get_level, a: number => num);
    cmd!(vm, "player", "SetAnim", player_set_anim, a: number, b: number);
    cmd!(vm, "player", "GetMainPlayer", player_get_main_player => num);
    cmd!(vm, "player", "SetMainPlayer", player_set_main_player, a: number);
    cmd!(vm, "player", "SetVisible", player_set_visible, a: number, b: number);
    cmd!(vm, "player", "SetWeapon", player_set_weapon, item: number, role: number);
    cmd!(vm, "player", "CreateSE", player_create_se, role: number, effect: number);
    if prequel {
        cmd!(vm, "player", "StopSE", player_stop_se, role: number);
        cmd!(vm, "player", "AddRefItem", player_add_ref_item, role: number, socket: number, model: number);
        cmd!(vm, "player", "RemoveRefItem", player_remove_ref_item, role: number, socket: number);
    }
    cmd!(vm, "player", "Remove", player_remove, a: number);
    cmd!(vm, "player", "AddPointLight", player_add_point_light,
        socket: number, r: number, g: number, b: number, radius: number, gain: number);
    cmd!(vm, "player", "RemovePointLight", player_remove_point_light);
    cmd!(vm, "player", "SetPointLightFlash", player_set_point_light_flash,
        low: number, high: number, speed: number, pause: number);
    cmd!(vm, "player", "IsPlayerInTeam", player_is_in_team, a: number => num);
    cmd!(vm, "player", "GetItemCount", player_get_item_count, a: number => num);
    cmd!(vm, "player", "AddItem", player_add_item, a: number, b: number);
    cmd!(vm, "player", "AddMoney", player_add_money, a: number);
    cmd!(vm, "player", "GetMoney", player_get_money => num);
    cmd!(vm, "player", "AutoSave", player_auto_save);
    cmd!(vm, "player", "AddMagic", player_add_magic, a: number);
    if prequel {
        cmd!(vm, "player", "AddTitleList", player_add_title, id: number, state: number);
        cmd!(vm, "player", "GetTitleStat", player_get_title_status, id: number => num);
        cmd!(vm, "player", "GetTitle", player_get_title, role: number => num);
    }
    vm.register_namespaced(
        "player",
        "GetWeaponModelID",
        pal5_player_get_weapon_model_id,
    );

    // ---- npc ----
    cmd!(vm, "npc", "Create", npc_create, a: number, b: number, c: number, d: number);
    cmd!(vm, "npc", "CreateSE", npc_create_se, handle: number, effect: number);
    cmd!(vm, "npc", "CreateScaledSE", npc_create_scaled_se, handle: number, effect: number, scale: number);
    cmd!(vm, "npc", "SetSEVisible", npc_set_se_visible, handle: number, visible: number);
    cmd!(vm, "npc", "StopSE", npc_stop_se, handle: number);
    cmd!(vm, "npc", "ScaleTo", npc_scale_to, handle: number, percent: number, seconds: number);
    cmd!(vm, "npc", "SetPatrolType", npc_set_patrol_type, handle: number, mode: number);
    cmd!(vm, "npc", "SetMoveSpace", npc_set_move_space, handle: number, radius: number);
    cmd!(vm, "npc", "AddPatrolPoint", npc_add_patrol_point, handle: number, x: number, z: number, dwell: number);
    cmd!(vm, "npc", "StopPatrol", npc_stop_patrol, handle: number);
    cmd!(vm, "npc", "ContinuePatrol", npc_continue_patrol, handle: number);
    cmd!(vm, "npc", "AddRefItem", npc_add_ref_item, handle: number, socket: number, model: number);
    cmd!(vm, "npc", "RemoveRefItem", npc_remove_ref_item, handle: number, socket: number);
    cmd!(vm, "npc", "CreateFloat", npc_create_float, a: number, b: number, c: number, d: number, e: number);
    cmd!(vm, "npc", "CreateMonster", npc_create_monster, a: number, b: number, c: number, d: number);
    cmd!(vm, "npc", "CreateObject", npc_create_object, a: number, b: number, c: number, d: number, e: number);
    cmd!(vm, "npc", "CreateChest", npc_create_chest, a: number, b: number, c: number, d: number);
    cmd!(vm, "npc", "SetPos", npc_set_pos, a: number, b: number, c: number);
    cmd!(vm, "npc", "SetPos3D", npc_set_pos_3d, a: number, b: number, c: number, d: number);
    if prequel {
        cmd!(vm, "npc", "__MoveTo", npc_move_to, handle: number, x: number, z: number => num);
        cmd!(vm, "npc", "__RunTo", npc_run_to, handle: number, x: number, z: number => num);
        cmd!(vm, "npc", "__MoveBackTo", npc_move_back_to, handle: number, x: number, z: number => num);
        cmd!(vm, "npc", "__DashTo", npc_dash_to, handle: number, x: number, z: number => num);
        cmd!(vm, "npc", "__FloatTo", npc_float_to, handle: number, x: number, y: number, z: number => num);
        cmd!(vm, "npc", "AttachNpc", npc_attach_npc, rider: number, carrier: number, x: number, y: number, z: number);
    } else {
        cmd!(vm, "npc", "MoveTo", npc_move_to, handle: number, x: number, z: number);
        cmd!(vm, "npc", "RunTo", npc_run_to, handle: number, x: number, z: number);
        cmd!(vm, "npc", "MoveBackTo", npc_move_back_to, handle: number, x: number, z: number);
        cmd!(vm, "npc", "DashTo", npc_dash_to, handle: number, x: number, z: number);
        cmd!(vm, "npc", "FloatTo", npc_float_to, handle: number, x: number, y: number, z: number);
    }
    cmd!(vm, "npc", "Follow", npc_follow, handle: number, target: number);
    cmd!(vm, "npc", "FollowPlayer", npc_follow_player, handle: number);
    cmd!(vm, "npc", "SetFollowDist", npc_set_follow_dist, handle: number, dist: number);
    cmd!(vm, "npc", "Stop", npc_stop, a: number);
    cmd!(vm, "npc", "SetVisible", npc_set_visible, a: number, b: number);
    cmd!(vm, "npc", "Disable", npc_disable, handle: number);
    cmd!(vm, "npc", "Enable", npc_enable, handle: number);
    cmd!(vm, "npc", "SetAppear", npc_set_appear, handle: number, mode: number, wait: number => num);
    cmd!(vm, "npc", "SetAppearTime", npc_set_appear_time, handle: number, seconds: number);
    cmd!(vm, "npc", "__DisappearDone", npc_disappear_done, handle: number => num);
    cmd!(vm, "npc", "Destroy", npc_destroy, a: number);
    cmd!(vm, "npc", "IsCreated", npc_is_created, a: number => num);
    cmd!(vm, "npc", "IsArrive", npc_is_arrive, handle: number, x: number, z: number => num);
    cmd!(vm, "npc", "SetAt", npc_set_at, a: number, b: number, c: number);
    cmd!(vm, "npc", "SetAtPos", npc_set_at_pos, a: number, b: number, c: number);
    cmd!(vm, "npc", "SetCollisionType", npc_set_collision_type, handle: number, mask: number);
    cmd!(vm, "npc", "SetRot", npc_set_rot, handle: number, angle: number);
    cmd!(vm, "npc", "SetHeadRot", npc_set_head_rot,
        handle: number, x: number, y: number, speed: number);
    cmd!(vm, "npc", "SetHeadRotTo", npc_set_head_rot_to,
        handle: number, target: number, speed: number);
    cmd!(vm, "npc", "__HeadTurnDone", npc_head_turn_done, handle: number => num);
    cmd!(vm, "npc", "TurnToPlayer", npc_turn_to_player, a: number);
    cmd!(vm, "npc", "GetCurrentID", npc_get_current_id => num);
    vm.register_namespaced("npc", "GetPos", pal5_npc_get_pos);
    vm.register_namespaced("npc", "GetAt", pal5_npc_get_at);
    cmd!(vm, "npc", "GetVisible", npc_get_visible, handle: number => num);
    cmd!(vm, "npc", "IsFly", npc_is_fly, handle: number => num);
    vm.register_namespaced("npc", "GetMonsterPic", pal5_npc_get_monster_pic);
    cmd!(vm, "npc", "GetScriptID", npc_get_script_id, handle: number => num);
    if prequel {
        cmd!(vm, "npc", "GetTemplateID", npc_get_template_id, handle: number => num);
        cmd!(vm, "npc", "GetCurrentAnim", npc_get_current_anim, handle: number => num);
    }
    cmd!(vm, "npc", "SetAnim", npc_set_anim, a: number, b: number);
    cmd!(vm, "npc", "SetAnimSpeed", npc_set_anim_speed, handle: number, speed: number);
    cmd!(vm, "npc", "AddAnimChain", npc_add_anim_chain, a: number, b: number, c: number);
    cmd!(vm, "npc", "TurnTo", npc_turn_to, a: number, b: number, c: number);
    cmd!(vm, "npc", "TurnToNpc", npc_turn_to_npc, a: number, b: number);
    cmd!(vm, "npc", "TurnToPos", npc_turn_to_pos, a: number, b: number, c: number);
    cmd!(vm, "npc", "SetSpeed", npc_set_speed, a: number, b: number);

    // ---- camera ----
    cmd!(vm, "camera", "ChangeCameraStatic", camera_change_static,
        a: number, b: number, c: number, d: number, e: number, f: number);
    cmd!(vm, "camera", "ChangeCameraStaticEye", camera_change_static_eye,
        a: number, b: number, c: number, d: number, e: number, f: number);
    cmd!(vm, "camera", "ChangeCameraStaticToNpc", camera_change_static_to_npc,
        a: number, b: number, c: number, d: number);
    cmd!(vm, "camera", "ChangeCameraPath", camera_change_path, a: string, b: string);
    cmd!(vm, "camera", "ChangeCameraAutoPath", camera_change_auto_path,
        look: string, eye: string, seconds: number);
    cmd!(vm, "camera", "ChangeCameraFixDegree", camera_change_fix_degree, a: number, b: number, c: number);
    cmd!(vm, "camera", "Save", camera_save);
    cmd!(vm, "camera", "Resume", camera_resume);
    cmd!(vm, "camera", "ChangeCameraBindNpc", camera_change_bind_npc,
        a: number, b: number, c: number, d: number);
    cmd!(vm, "camera", "SetBindNpcOffset", camera_set_bind_npc_offset,
        a: number, b: number, c: number);
    cmd!(vm, "camera", "ResetLerp", camera_reset_lerp, a: number);
    cmd!(vm, "camera", "SetFOV", camera_set_fov, x: number, y: number);
    cmd!(vm, "camera", "SetTargetYOffset", camera_set_target_y_offset, y: number);
    if prequel {
        cmd!(vm, "camera", "ResetLerpS", camera_reset_lerp_speed, a: number);
        cmd!(vm, "camera", "LockWheel", camera_lock_wheel, a: number);
        cmd!(vm, "camera", "SetFOVRate", camera_set_fov_rate, percent: number);
    }
    cmd!(vm, "camera", "ChangeCameraFree", camera_change_free);
    cmd!(vm, "camera", "Shake", camera_shake, duration: number, amplitude: number);

    // ---- effect ----
    cmd!(vm, "effect", "FadeIn", effect_fade_in, a: number, b: number);
    cmd!(vm, "effect", "FadeOut", effect_fade_out, a: number, b: number);
    cmd!(vm, "effect", "FadeInWhite", effect_fade_in_white, a: number, b: number);
    cmd!(vm, "effect", "FadeOutWhite", effect_fade_out_white, a: number, b: number);
    cmd!(vm, "effect", "Clear", effect_clear);
    cmd!(vm, "effect", "SetFilterTexture", effect_set_filter_texture, picture: number, mode: number);
    if prequel {
        cmd!(vm, "effect", "SetFadeTarget", effect_set_fade_target, percent: number);
    }

    // ---- ui ----
    cmd!(vm, "ui", "Dialog", ui_dialog,
        a: number, b: number, c: number, d: number, e: number, f: number);
    cmd!(vm, "ui", "Dialog_t", ui_dialog_t,
        a: number, b: number, c: number, d: number, e: number, f: number, seconds: number);
    cmd!(vm, "ui", "DialogChoose", ui_dialog_choose,
        a: number, b: number, c: number, d: number, e: number, f: number);
    vm.register_namespaced("ui", "PopoChoose", pal5_ui_popo_choose);
    cmd!(vm, "ui", "Message", ui_message, t: string);
    cmd!(vm, "ui", "CloseStartMenu", ui_close_start_menu);
    cmd!(vm, "ui", "ShowModelDlg", ui_show_model_dialog);
    cmd!(vm, "ui", "ShowPicDlg", ui_show_pic_dialog, picture: number, caption: number);
    cmd!(vm, "ui", "ShowHelpDlg", ui_show_help_dialog, id: number);
    cmd!(vm, "ui", "ShowTimerDlg", ui_show_timer_dialog, show: number, seconds: number);
    cmd!(vm, "ui", "ShowCount", ui_show_count, flag: number, show: number);
    cmd!(vm, "ui", "SetDialogFontSize", ui_set_dialog_font_size, a: number);
    if prequel {
        vm.register_namespaced("ui", "SetDialogHeadSize", pal5q_set_dialog_head_size);
    }

    // ---- map ----
    register_map_wave_commands(&vm);
    cmd!(vm, "map", "CreateNameSE", map_create_name_se, a: number);
    cmd!(vm, "map", "ChangeNoScript", map_change_no_script, a: number, b: number);
    cmd!(vm, "map", "Change", map_change, a: number, b: number => num);
    cmd!(vm, "map", "GetCurrentMapID", map_get_current_map_id => num);
    if prequel {
        cmd!(vm, "map", "GetScriptID", map_get_script_id => num);
    }
    cmd!(vm, "map", "SetViewRange", map_set_view_range, a: number);
    cmd!(vm, "map", "AddEvent", map_add_event,
        a: number, b: number, c: number, d: number, e: number);
    if prequel {
        cmd!(vm, "map", "ClearAllEvents", map_clear_script_events);
        cmd!(vm, "map", "DestroyMonster", map_destroy_monster, handle: number);
        cmd!(vm, "map", "ClearAllMonsters", map_clear_all_monsters);
    }
    cmd!(vm, "map", "Weather", map_weather, a: number, b: number, c: number);
    cmd!(vm, "map", "SetGrassColor", map_set_grass_color, r: number, g: number, b: number);
    cmd!(vm, "map", "SetAmbColor", map_set_amb_color, r: number, g: number, b: number);
    cmd!(vm, "map", "SetDirColor", map_set_dir_color, r: number, g: number, b: number);
    cmd!(vm, "map", "EnablePreLight", map_enable_pre_light, enable: number);
    cmd!(
        vm,
        "map",
        "ChangeFog",
        map_change_fog,
        start: number,
        end: number,
        r: number,
        g: number,
        b: number,
        duration: number
    );

    // ---- battle ----
    vm.register_namespaced("battle", "Begin", pal5_battle_begin);
    cmd!(vm, "battle", "GetRndNumber", battle_get_rnd_number, min: number, max: number => num);

    // ---- stubs (logged no-ops for deferred systems) ----
    for (ns, name) in STUBS {
        vm.register_namespaced(ns, name, pal5_noop);
    }

    vm.load_chunk(HARNESS.as_bytes(), "pal5_harness")?;
    if prequel && interactive {
        vm.register("__pal5_cutscene_skipping", pal5_cutscene_skipping);
        vm.register("__pal5_end_cutscene_skip", pal5_end_cutscene_skip);
        vm.register("__pal5_commit_script_state", pal5_commit_script_state);
        vm.load_chunk(include_bytes!("cutscene_queue.lua"), "pal5_cutscene_queue")?;
    }
    Ok(vm)
}

/// Commands registered as no-ops for deferred gameplay systems. They
/// MUST still be registered so scripts don't hit `call nil`.
const STUBS: &[(&str, &str)] = &[
    // global extras.
    ("global", "EndSceu67ne"),
    // player grants / stats / lighting.
    ("player", "AddEquip"),
    ("player", "AddFormula"),
    ("player", "ChangeLevel"),
    ("player", "ChangeMP"),
    ("player", "ChangeHP"),
    ("player", "SetXiuWei"),
    // npc AI / collision / attachments / props.
    ("npc", "SetFightSpace"),
    ("npc", "SetRefreshTime"),
    ("npc", "SetViewSpace"),
    // map / effect / ui extras.
    ("map", "SceneEffect"),
    ("effect", "BlackWhite"),
    ("effect", "Heat"),
    ("effect", "MotionBlur"),
    ("effect", "Sepia"),
    ("effect", "Transition"),
    ("ui", "CloseFan"),
    ("ui", "CloseSmallRender"),
    ("ui", "MirrorPic"),
    ("ui", "AddQuest"),
    ("ui", "FinishQuest"),
    ("ui", "Popo"),
    ("ui", "Popo_Auto"),
    ("ui", "SetSmallRenderPos"),
    ("ui", "ShowSmallRender"),
    ("ui", "ShowWorldMap"),
];

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    #[test]
    fn native_map_wave_exports_return_nothing_without_queuing() {
        for prequel in [false, true] {
            let vm = Lua51Vm::create(Rc::new(RefCell::new(()))).unwrap();
            register_map_wave_commands(&vm);
            vm.load_chunk(
                br##"
                    function check_waves()
                        assert(select("#", map.StartWave(1, nil, "ignored")) == 0)
                        assert(select("#", map.EndWave()) == 0)
                    end
                    check_waves()
                    flag, camera, effect, npc, player, ui, battle = {}, {}, {}, {}, {}, {}, {}
                    global = {BeginScene = function() end}
                    local commits = 0
                    function __pal5_commit_script_state() commits = commits + 1 end
                    function __pal5_cutscene_skipping() return false end
                    function __pal5_end_cutscene_skip() end
                    function check_cutscene()
                        __pal5_run_entry(function()
                            global.BeginScene()
                            check_waves()
                        end)
                        assert(commits == 2) -- Drain setup and BeginScene only.
                    end
                "##,
                "native_map_wave_exports",
            )
            .unwrap();
            if prequel {
                vm.load_chunk(include_bytes!("cutscene_queue.lua"), "pal5_cutscene_queue")
                    .unwrap();
                vm.load_chunk(b"check_cutscene()", "native_map_wave_cutscene")
                    .unwrap();
            }
        }
    }

    fn movement_wait_vm(prequel: bool) -> Lua51Vm<()> {
        let vm = Lua51Vm::create(Rc::new(RefCell::new(()))).unwrap();
        vm.register_namespaced("global", "Wait", pal5_wait);
        vm.load_chunk(
            br#"
                npc, player, ui, battle, map = {}, {}, {}, {}, {}
                moved, ready, after = false, false, false
                function mock_move(name)
                    return function(handle, x, ...)
                        if expected_move then
                            assert(name == expected_move and x == -20.9)
                            if name == "FloatTo" then
                                local y, z = ...
                                assert(y == 0.9 and z == 30.9)
                            else
                                assert((...) == 30.9)
                            end
                        end
                        moved = true
                        return handle ~= 99 and 1 or 0
                    end
                end
                function __pal5_npc_at(handle, x, y, z)
                    assert(moved and not after)
                    assert(handle == 7 and x == -20 and y == expected_y and z == 30)
                    return ready and 1 or 0
                end
                function mock_player_move(name)
                    return function(...)
                        if expected_player_move then
                            assert(name == expected_player_move)
                            local x, z = ...
                            assert(x == -20.9 and z == 30.9)
                        else
                            move_args = {...}
                        end
                        moved = true
                    end
                end
                function __pal5_player_at(x, z)
                    assert(moved and not after)
                    assert(x == -20 and z == 30)
                    return ready and 1 or 0
                end
            "#,
            "movement fixtures",
        )
        .unwrap();
        let binding_prefix = if prequel { "__" } else { "" };
        vm.load_chunk(
            format!(
                r#"for _, name in ipairs({{"MoveTo", "RunTo", "MoveBackTo", "DashTo", "FloatTo"}}) do
                       npc["{binding_prefix}" .. name] = mock_move(name)
                   end
                   for _, name in ipairs({{"MoveTo", "MoveBackTo"}}) do
                       player["{binding_prefix}" .. name] = mock_player_move(name)
                   end"#
            )
            .as_bytes(),
            "movement bindings",
        )
        .unwrap();
        vm.load_chunk(HARNESS.as_bytes(), "pal5_harness").unwrap();
        vm
    }

    fn cutscene_vm() -> Lua51Vm<()> {
        let vm = Lua51Vm::create(Rc::new(RefCell::new(()))).unwrap();
        vm.register_namespaced("global", "Wait", pal5_wait);
        vm.register_namespaced("global", "IsWaiting", pal5q_is_waiting);
        vm.register_namespaced("global", "IsDLCActived", pal5_is_dlc_actived);
        vm.load_chunk(
            br#"
                flag, camera, effect, npc, player, ui, battle, map = {}, {}, {}, {}, {}, {}, {}, {}
                local events = {}
                local function record(event) events[#events + 1] = event end
                function check_events(expected)
                    local actual = table.concat(events, ",")
                    assert(actual == expected, "dispatch: " .. actual)
                end
                function __pal5_cutscene_skipping() return skipping == true end
                function __pal5_end_cutscene_skip() skipping = false end
                local pending, committed
                function flag.SetValue(id, value) assert(id == 12555); pending = value end
                function flag.GetValue(id) assert(id == 12555); return committed end
                function __pal5_commit_script_state() committed = pending end
                local script_param
                function global.PushParam(value) script_param = value end
                function __pal5_take_script_param()
                    if script_param and script_param > 0 then
                        local value = script_param
                        script_param = nil
                        return value
                    end
                end
                local game_state = 1
                function global.BeginScene() game_state = 3; record("begin") end
                function global.EndScene() game_state = 1; record("end") end
                function global.GetGameStat() return game_state end
                function global.GetMonsterPicID(handle) assert(handle == 7); return 8194 end
                function global.GetItemName(id) assert(id == 7); return string.char(178, 226, 202, 212) end
                function global.PlayCg(id) assert(id == 8); record("movie") end
                function global.SetSoundVolume(volume)
                    assert(volume == 50)
                    record("sound-volume")
                end
                function global.PlaySoundLoop(id, volume)
                    assert(id == 10 and volume == 80)
                    record("loop")
                end
                function global.StopLastLoopSound() record("stop-loop") end
                function npc.GetPos(id) assert(id == 7); return -10, 20, 30 end
                function npc.GetVisible(id) assert(id == 7); return 0 end
                function npc.GetScriptID(id) assert(id == 7); return 23 end
                function npc.GetTemplateID(id) assert(id == 7); return 42 end
                function npc.GetMonsterPic(id) assert(id == 5621); return 8007 end
                function npc.IsFly(id) assert(id == 7); return -2 end
                function npc.GetCurrentAnim(id) assert(id == 7); return 2 end
                function player.GetAt() return -0.6, 0.8 end
                function player.GetMoney() return 100 end
                function player.AutoSave(...)
                    assert(select('#', ...) == 0 and flag.GetValue(12555) == 1)
                    record("autosave")
                end
                function player.CreateSE(role, effect)
                    assert(role == 16 and effect == 10)
                    record("create-se")
                end
                function player.StopSE(role)
                    assert(role == 16)
                    record("stop-se")
                end
                function player.AddRefItem(role, socket, model)
                    assert(role == 16 and socket == 49 and model == 701)
                    record("attach")
                end
                function player.RemoveRefItem(role, socket)
                    assert(role == 16 and socket == 49)
                    record("detach")
                end
                function map.GetScriptID() return 7001 end
                function camera.SetFOVRate(rate) assert(rate == 85); record("fov") end
                function camera.SetTargetYOffset(y) assert(y == -20.5); record("target-offset") end
                function camera.SetFOV(x, y)
                    assert(x == 625.9 and y == 250.9)
                    record("view-window")
                end
                function camera.Resume() record("camera") end
                function effect.SetFilterTexture(picture, mode)
                    record("filter-" .. picture .. "-" .. mode)
                end
                function effect.Clear() record("clear-effects") end
                function map.AddEvent(...) record("add" .. select(4, ...)) end
                function map.ClearAllEvents() record("clear-events") end
                function npc.CreateMonster(template, handle, x, z)
                    assert(template == 5736 and handle == 303 and x == 1970 and z == 4979)
                    record("create-monster")
                end
                function map.DestroyMonster(handle)
                    assert(handle == 303)
                    record("destroy-monster")
                end
                function npc.Disable(id) assert(id == 7); record("disable") end
                function ui.Dialog() error("unexpected skipped dialogue") end
                function ui.ShowTimerDlg(show, seconds) record("timer-" .. show .. "-" .. seconds) end
                function ui.ShowCount(id, show) record("count-" .. id .. "-" .. show) end
                function ui.ShowHelpDlg(id) assert(id == 5); record("help") end
                function ui.ShowPicDlg(id, caption)
                    if id == 13226 and caption == 0 then
                        record("picture")
                    elseif id == 8007 and caption == 22201 then
                        record("bestiary-picture")
                    else
                        error("unexpected picture arguments")
                    end
                end
                function ui.SetDialogHeadSize(width, height)
                    assert(width == 400 and height == 500)
                    record("portrait-size")
                end
                function global.EnableSkipDialog(enabled)
                    record(enabled == 0 and "advance-off" or "advance-on")
                end
                function ui.Dialog_t(a, b, c, d, e, f, seconds)
                    assert(a == 1 and b == 2 and c == 3 and d == 4 and e == 5 and f == 6)
                    assert(seconds == 0.75)
                    record("timed-dialog")
                    dialog_open = true
                end
                function __pal5_dialog_open() return dialog_open and 1 or 0 end
                function npc.__MoveBackTo() error("unexpected backward movement") end
                function npc.__RunTo(handle, x, z)
                    assert(handle == 7 and x == 10 and z == 20)
                    record(skipping and "snap" or "run")
                    return 1
                end
                function __pal5_npc_at() return ready and 1 or 0 end
                function __pal5_load(id)
                    assert(id == 13588)
                    return function()
                        assert(flag.GetValue(12555) == 1)
                        record("load-child")
                        global.BeginScene()
                        camera.Resume()
                        global.EndScene()
                    end
                end
            "#,
            "cutscene bindings",
        )
        .unwrap();
        vm.load_chunk(HARNESS.as_bytes(), "pal5_harness").unwrap();
        vm.load_chunk(include_bytes!("cutscene_queue.lua"), "pal5_cutscene_queue")
            .unwrap();
        vm
    }

    #[test]
    fn prequel_is_waiting_returns_the_native_numeric_result_during_production() {
        cutscene_vm()
            .load_chunk(
                br#"
                    assert(global.IsWaiting() == 1)
                    __pal5_run_entry(function()
                        global.BeginScene()
                        assert(global.IsWaiting() == 1)
                        check_events("")
                        global.EndScene()
                    end)
                    check_events("begin,end")
                "#,
                "immediate IsWaiting getter",
            )
            .unwrap();
    }

    #[test]
    fn dlc_activation_ignores_the_id_even_during_prequel_production() {
        cutscene_vm()
            .load_chunk(
                br#"
                    assert(global.IsDLCActived(1) == 1)
                    __pal5_run_entry(function()
                        global.BeginScene()
                        assert(global.IsDLCActived(-23.5) == 1)
                        assert(global.IsDLCActived() == 1)
                        check_events("")
                        global.EndScene()
                    end)
                    check_events("begin,end")
                "#,
                "immediate DLC activation getter",
            )
            .unwrap();
    }

    #[test]
    fn prequel_call_script_passes_the_queued_parameter_only_to_a_loaded_entry() {
        cutscene_vm()
            .load_chunk(
                br##"
                    local seen = {}
                    function __pal5_load(id)
                        if id == 1 then return nil end
                        return function(...)
                            local count = select("#", ...)
                            seen[#seen + 1] = count == 0 and "none" or tostring((...))
                        end
                    end
                    __pal5_run_entry(function()
                        global.BeginScene()
                        global.PushParam(9)
                        global.PushParam(17)
                        global.CallScript(1)
                        global.CallScript(2)
                        global.CallScript(3)
                        global.EndScene()
                        assert(#seen == 0)
                    end)
                    assert(table.concat(seen, ",") == "17,none")
                "##,
                "queued one-shot script parameter",
            )
            .unwrap();
    }

    #[test]
    fn prequel_portrait_size_dispatches_before_the_queued_dialogue() {
        let mut vm = cutscene_vm();
        vm.load_chunk(
            br#"
                function run()
                    __pal5_run_entry(function()
                        global.BeginScene()
                        ui.SetDialogHeadSize(400, 500)
                        ui.Dialog_t(1, 2, 3, 4, 5, 6, 0.75)
                        check_events("")
                        global.EndScene()
                    end)
                end
            "#,
            "dialogue portrait size",
        )
        .unwrap();
        vm.start_function("run").unwrap();
        assert_eq!(vm.execute().unwrap(), 0.05_f32);
        vm.load_chunk(
            b"check_events('begin,portrait-size,timed-dialog')",
            "portrait size applied before dialogue",
        )
        .unwrap();
    }

    #[test]
    fn prequel_timed_dialog_preserves_duration_and_is_omitted_during_skip() {
        let mut vm = cutscene_vm();
        vm.load_chunk(
            br#"
                function run()
                    __pal5_run_entry(function()
                        global.BeginScene()
                        global.EnableSkipDialog(0)
                        ui.Dialog_t(1, 2, 3, 4, 5, 6, 0.75)
                        global.EnableSkipDialog(1)
                        global.EndScene()
                        check_events("")
                    end)
                    check_events("begin,advance-off,timed-dialog,advance-on,end")
                    skipping = true
                    __pal5_run_entry(function()
                        global.BeginScene()
                        global.EnableSkipDialog(0)
                        ui.Dialog_t(1, 2, 3, 4, 5, 6, 0.75)
                        global.EnableSkipDialog(1)
                        global.EndScene()
                    end)
                    check_events("begin,advance-off,timed-dialog,advance-on,end,begin,advance-off,advance-on,end")
                    global.Wait(9)
                end
            "#,
            "produce timed dialogue",
        )
        .unwrap();
        vm.start_function("run").unwrap();
        assert_eq!(vm.execute().unwrap(), 0.05_f32);
        vm.load_chunk(
            b"check_events('begin,advance-off,timed-dialog'); dialog_open = false",
            "dialogue expired",
        )
        .unwrap();
        assert_eq!(vm.execute().unwrap(), 0.0);
        assert_eq!(vm.execute().unwrap(), 9.0);
    }

    #[test]
    fn prequel_field_queries_return_immediately_but_loop_audio_keeps_queue_order() {
        let vm = cutscene_vm();
        vm.load_chunk(
            br#"
                __pal5_run_entry(function()
                    global.BeginScene()
                    global.SetSoundVolume(50)
                    global.PlaySoundLoop(10, 80)
                    local x, y, z = npc.GetPos(7)
                    assert(x == -10 and y == 20 and z == 30)
                    assert(npc.GetVisible(7) == 0 and npc.GetScriptID(7) == 23)
                    assert(npc.GetTemplateID(7) == 42)
                    assert(npc.IsFly(7) == -2)
                    assert(global.GetMonsterPicID(7) == 8194)
                    assert(global.GetItemName(7) == string.char(178, 226, 202, 212))
                    assert(npc.GetCurrentAnim(7) == 2)
                    local dx, dz = player.GetAt()
                    assert(dx == -0.6 and dz == 0.8)
                    assert(player.GetMoney() == 100 and map.GetScriptID() == 7001)
                    camera.SetFOV(625.9, 250.9)
                    camera.SetFOVRate(85)
                    camera.SetTargetYOffset(-20.5)
                    global.StopLastLoopSound()
                    global.EndScene()
                    check_events("")
                end)
                check_events("begin,sound-volume,loop,view-window,fov,target-offset,stop-loop,end")
            "#,
            "queued loop audio and immediate getters",
        )
        .unwrap();
    }

    #[test]
    fn prequel_autosave_dispatches_after_prior_story_commands() {
        cutscene_vm()
            .load_chunk(
                br#"
                    __pal5_run_entry(function()
                        global.BeginScene()
                        flag.SetValue(12555, 1)
                        player.AutoSave()
                        assert(flag.GetValue(12555) == nil)
                        check_events("")
                        global.EndScene()
                    end)
                    assert(flag.GetValue(12555) == 1)
                    check_events("begin,autosave,end")
                "#,
                "queued autosave",
            )
            .unwrap();
    }

    #[test]
    fn prequel_timer_dialog_show_and_hide_keep_cutscene_order() {
        cutscene_vm()
            .load_chunk(
                br#"
                    __pal5_run_entry(function()
                        global.BeginScene()
                        ui.ShowTimerDlg(1, 120)
                        ui.ShowTimerDlg(0, 0)
                        global.EndScene()
                        check_events("")
                    end)
                    check_events("begin,timer-1-120,timer-0-0,end")
                "#,
                "queued timer dialog",
            )
            .unwrap();
    }

    #[test]
    fn prequel_effect_clear_replays_between_filter_commands_during_skip() {
        cutscene_vm()
            .load_chunk(
                br#"
                    skipping = true
                    local script = coroutine.create(function()
                        __pal5_run_entry(function()
                            global.BeginScene()
                            effect.SetFilterTexture(10343, 1)
                            effect.Clear()
                            camera.Resume()
                            effect.SetFilterTexture(0, 0)
                            global.EndScene()
                            check_events("")
                        end)
                    end)
                    assert(coroutine.resume(script))
                    check_events("begin,filter-10343-1,clear-effects,camera,filter-0-0,end")
                    assert(coroutine.status(script) == "suspended")
                    assert(coroutine.resume(script))
                    assert(coroutine.status(script) == "dead")
                "#,
                "queued screen filter",
            )
            .unwrap();
    }

    #[test]
    fn prequel_help_dispatches_and_yields_even_during_skip() {
        cutscene_vm()
            .load_chunk(
                br#"
                    skipping = true
                    local script = coroutine.create(function()
                        __pal5_run_entry(function()
                            global.BeginScene()
                            ui.ShowHelpDlg(5)
                            camera.Resume()
                            global.EndScene()
                        end)
                    end)
                    assert(coroutine.resume(script))
                    assert(coroutine.status(script) == "suspended")
                    check_events("begin,help")
                    assert(coroutine.resume(script))
                    check_events("begin,help,camera,end")
                    assert(coroutine.resume(script))
                    assert(coroutine.status(script) == "dead")
                "#,
                "queued scripted help",
            )
            .unwrap();
    }

    #[test]
    fn prequel_template_portrait_is_immediate_when_used_by_a_queued_picture_dialog() {
        cutscene_vm()
            .load_chunk(
                br#"
                    local script = coroutine.create(function()
                        __pal5_run_entry(function()
                            global.BeginScene()
                            ui.ShowPicDlg(npc.GetMonsterPic(5621), 22201)
                            check_events("")
                            global.EndScene()
                        end)
                    end)
                    assert(coroutine.resume(script))
                    assert(coroutine.status(script) == "suspended")
                    check_events("begin,bestiary-picture")
                    assert(coroutine.resume(script))
                    check_events("begin,bestiary-picture,end")
                "#,
                "immediate template portrait",
            )
            .unwrap();
    }

    #[test]
    fn prequel_picture_dialog_yields_in_order_and_is_omitted_during_skip() {
        cutscene_vm()
            .load_chunk(
                br#"
                    local function scene()
                        __pal5_run_entry(function()
                            global.BeginScene()
                            ui.ShowPicDlg(13226, 0)
                            camera.Resume()
                            global.EndScene()
                        end)
                    end
                    local normal = coroutine.create(scene)
                    assert(coroutine.resume(normal))
                    assert(coroutine.status(normal) == "suspended")
                    check_events("begin,picture")
                    assert(coroutine.resume(normal))
                    assert(coroutine.status(normal) == "dead")
                    check_events("begin,picture,camera,end")
                    skipping = true
                    local skip = coroutine.create(scene)
                    assert(coroutine.resume(skip))
                    check_events("begin,picture,camera,end,begin,camera,end")
                    assert(coroutine.status(skip) == "suspended")
                    assert(coroutine.resume(skip))
                    assert(coroutine.status(skip) == "dead")
                "#,
                "queued scripted picture",
            )
            .unwrap();
    }

    #[test]
    fn prequel_flag_counter_show_replace_and_hide_keep_cutscene_order() {
        cutscene_vm()
            .load_chunk(
                br#"
                    __pal5_run_entry(function()
                        global.BeginScene()
                        ui.ShowCount(12555, 1)
                        flag.SetValue(12555, 7)
                        ui.ShowCount(12556, -1)
                        ui.ShowCount(12556, 0)
                        global.EndScene()
                        check_events("")
                    end)
                    check_events("begin,count-12555-1,count-12556--1,count-12556-0,end")
                    assert(flag.GetValue(12555) == 7)
                "#,
                "queued flag counter",
            )
            .unwrap();
    }

    #[test]
    fn prequel_destroy_monster_uses_the_spawn_handle_in_queue_order() {
        cutscene_vm()
            .load_chunk(
                br#"
                    __pal5_run_entry(function()
                        global.BeginScene()
                        npc.CreateMonster(5736, 303, 1970, 4979)
                        map.DestroyMonster(303)
                        global.EndScene()
                        check_events("")
                    end)
                    check_events("begin,create-monster,destroy-monster,end")
                "#,
                "queued monster destruction",
            )
            .unwrap();
    }

    #[test]
    fn prequel_clear_events_dispatches_between_old_and_new_events() {
        cutscene_vm()
            .load_chunk(
                br#"
                    __pal5_run_entry(function()
                        global.BeginScene()
                        map.AddEvent(10, 20, 30, 1001, 0)
                        map.ClearAllEvents()
                        map.AddEvent(10, 20, 30, 1002, 0)
                        global.EndScene()
                        check_events("")
                    end)
                    check_events("begin,add1001,clear-events,add1002,end")
                "#,
                "queued clear map events",
            )
            .unwrap();
    }

    #[test]
    fn prequel_player_effect_stop_dispatches_after_creation() {
        cutscene_vm()
            .load_chunk(
                br#"
                    __pal5_run_entry(function()
                        global.BeginScene()
                        player.CreateSE(16, 10)
                        player.StopSE(16)
                        global.EndScene()
                        check_events("")
                    end)
                    check_events("begin,create-se,stop-se,end")
                "#,
                "queued player effect stop",
            )
            .unwrap();
    }

    #[test]
    fn prequel_game_state_query_is_immediate_and_observes_dispatched_commands() {
        cutscene_vm()
            .load_chunk(
                br#"
                    __pal5_run_entry(function()
                        global.BeginScene()
                        assert(global.GetGameStat() == 1)
                    end)
                    assert(global.GetGameStat() == 3)
                    __pal5_run_entry(function()
                        global.EndScene()
                        assert(global.GetGameStat() == 3)
                    end)
                    assert(global.GetGameStat() == 1)
                "#,
                "immediate gameplay state",
            )
            .unwrap();
    }

    #[test]
    fn prequel_player_ref_items_dispatch_in_order() {
        cutscene_vm()
            .load_chunk(
                br#"
                    __pal5_run_entry(function()
                        global.BeginScene()
                        player.AddRefItem(16, 49, 701)
                        player.RemoveRefItem(16, 49)
                        global.EndScene()
                        check_events("")
                    end)
                    check_events("begin,attach,detach,end")
                "#,
                "queued player ref items",
            )
            .unwrap();
    }

    #[test]
    fn prequel_cutscene_skip_drains_to_end_scene_without_consuming_the_child_tail() {
        let mut vm = cutscene_vm();
        vm.load_chunk(
            br#"
                function run()
                    __pal5_run_entry(function()
                        global.BeginScene()
                        global.Wait(3)
                        npc.RunTo(7, 10, 20, 1)
                        ui.Dialog(1, 2, 3, 4, 5, 6)
                        flag.SetValue(12555, 1)
                        global.CallScript(13588)
                        npc.Disable(7)
                        global.EndScene()
                        global.Wait(5)
                        camera.Resume()
                    end)
                    check_events("begin,snap,load-child,disable,end,camera,begin,camera,end")
                    global.Wait(9)
                end
            "#,
            "parent and nested cutscenes",
        )
        .unwrap();
        vm.start_function("run").unwrap();
        assert_eq!(vm.execute().unwrap(), 3.0);
        vm.load_chunk(b"check_events('begin'); skipping = true", "press skip")
            .unwrap();
        assert_eq!(vm.execute().unwrap(), 0.0);
        vm.load_chunk(
            b"check_events('begin,snap,load-child,disable,end'); assert(not skipping)",
            "skip boundary",
        )
        .unwrap();
        assert_eq!(vm.execute().unwrap(), 5.0);
        assert_eq!(vm.execute().unwrap(), 9.0);
    }

    #[test]
    fn prequel_cutscene_keeps_normal_waits_and_stops_before_playing_a_movie() {
        let mut vm = cutscene_vm();
        vm.load_chunk(
            br#"
                function run()
                    __pal5_run_entry(function()
                        global.BeginScene()
                        npc.RunTo(7, 10, 20, 1)
                        global.Wait(3)
                        global.PlayCg(8)
                        global.Wait(5)
                        global.EndScene()
                    end)
                    global.Wait(9)
                end
            "#,
            "movie boundary",
        )
        .unwrap();
        vm.start_function("run").unwrap();
        assert_eq!(vm.execute().unwrap(), 0.05_f32);
        vm.load_chunk(b"check_events('begin,run'); ready = true", "actor arrived")
            .unwrap();
        assert_eq!(vm.execute().unwrap(), 3.0);
        vm.load_chunk(b"skipping = true", "press skip").unwrap();
        assert_eq!(vm.execute().unwrap(), 0.0);
        vm.load_chunk(
            b"check_events('begin,run,movie'); assert(not skipping)",
            "movie requested before stopping",
        )
        .unwrap();
        assert_eq!(vm.execute().unwrap(), 5.0);
        assert_eq!(vm.execute().unwrap(), 9.0);
    }

    #[test]
    fn prequel_call_script_before_begin_scene_keeps_its_fifo_position() {
        let mut vm = cutscene_vm();
        vm.load_chunk(
            br#"
                function run()
                    __pal5_run_entry(function()
                        flag.SetValue(12555, 1)
                        global.CallScript(13588)
                        global.BeginScene()
                        flag.SetValue(12555, 2)
                        global.EndScene()
                    end)
                    check_events("load-child,begin,end,begin,camera,end")
                    assert(flag.GetValue(12555) == 2)
                    global.Wait(9)
                end
            "#,
            "call before begin scene",
        )
        .unwrap();
        vm.start_function("run").unwrap();
        assert_eq!(vm.execute().unwrap(), 9.0);
    }

    #[test]
    fn prequel_npc_movement_waits_for_the_requested_axes_before_the_next_command() {
        for name in ["MoveTo", "RunTo", "MoveBackTo", "DashTo", "FloatTo"] {
            let mut vm = movement_wait_vm(true);
            let (height_arg, expected_y) = if name == "FloatTo" {
                ("0.9, ", "0")
            } else {
                ("", "nil")
            };
            vm.load_chunk(
                format!(
                    r#"expected_move, expected_y = "{name}", {expected_y}
                       function run()
                           npc.{name}(7, -20.9, {height_arg}30.9, -1.5)
                           after = true
                       end"#
                )
                .as_bytes(),
                "script with implicit wait",
            )
            .unwrap();
            vm.start_function("run").unwrap();
            assert_eq!(vm.execute().unwrap(), 0.05);
            assert_eq!(vm.execute().unwrap(), 0.05);
            vm.load_chunk(b"assert(moved and not after); ready = true", "NPC arrived")
                .unwrap();
            assert_eq!(vm.execute().unwrap(), 0.0);
            vm.load_chunk(b"assert(after)", "script continued").unwrap();
        }
    }

    #[test]
    fn npc_movement_does_not_wait_without_an_eligible_prequel_request() {
        let vm = movement_wait_vm(true);
        vm.load_chunk(
            br#"
                function __pal5_npc_at() error("unexpected wait") end
                for _, name in ipairs({"MoveTo", "RunTo", "MoveBackTo", "DashTo"}) do
                    for _, wait in ipairs({0, 0.9, -0.9}) do
                        npc[name](7, 0, 0, wait)
                    end
                    npc[name](7, 0, 0)
                    npc[name](99, 0, 0, 1)
                end
                npc.FloatTo(7, 0, 0, 0, 0.9)
                npc.FloatTo(7, 0, 0, 0)
                npc.FloatTo(99, 0, 0, 0, 1)
                assert(moved)
            "#,
            "unflagged or missing NPC",
        )
        .unwrap();

        let pal5 = movement_wait_vm(false);
        pal5.load_chunk(
            br#"for _, name in ipairs({"MoveTo", "RunTo", "MoveBackTo", "DashTo"}) do
                    npc[name](7, 0, 0, 1)
                end
                npc.FloatTo(7, 0, 0, 0, 1)
                assert(moved)"#,
            "PAL5 ignores wait arguments",
        )
        .unwrap();
    }

    #[test]
    fn prequel_player_movement_waits_for_leader_position_before_the_next_command() {
        let mut vm = movement_wait_vm(true);
        vm.load_chunk(
            br#"
                function run()
                    expected_player_move = "MoveTo"
                    player.MoveTo(-20.9, 30.9, 1)
                    expected_player_move = "MoveBackTo"
                    moved, ready = false, false
                    player.MoveBackTo(-20.9, 30.9, -1.5)
                    after = true
                end
            "#,
            "leader moves with implicit waits",
        )
        .unwrap();
        vm.start_function("run").unwrap();
        assert_eq!(vm.execute().unwrap(), 0.05);
        vm.load_chunk(
            b"assert(moved and not after and expected_player_move == 'MoveTo'); ready = true",
            "leader arrived after moving forward",
        )
        .unwrap();
        assert_eq!(vm.execute().unwrap(), 0.05);
        vm.load_chunk(
            b"assert(moved and not after and expected_player_move == 'MoveBackTo'); ready = true",
            "leader arrived after moving backward",
        )
        .unwrap();
        assert_eq!(vm.execute().unwrap(), 0.0);
        vm.load_chunk(b"assert(after)", "script continued").unwrap();
    }

    #[test]
    fn player_movement_does_not_wait_without_a_nonzero_prequel_flag() {
        let vm = movement_wait_vm(true);
        vm.load_chunk(
            br#"
                function __pal5_player_at() error("unexpected wait") end
                for _, name in ipairs({"MoveTo", "MoveBackTo"}) do
                    player[name](10, 20)
                    for _, wait in ipairs({0, 0.9, -0.9}) do
                        player[name](10, 20, wait)
                    end
                end
            "#,
            "unflagged Prequel movement",
        )
        .unwrap();

        let pal5 = movement_wait_vm(false);
        pal5.load_chunk(
            br#"
                function __pal5_player_at() error("unexpected wait") end
                player.MoveTo(10, 20, 1)
                assert(moved and move_args[1] == 10 and move_args[2] == 20)
                moved = false
                player.MoveBackTo(1, 10, 20)
                assert(moved and move_args[1] == 1 and move_args[2] == 10 and move_args[3] == 20)
            "#,
            "PAL5 movement signatures",
        )
        .unwrap();
    }
}
