//! PAL5 Lua command bridge: `extern "C"` trampolines, namespaced
//! registration, the dispatch harness, and the `__pal5_load`/
//! `__pal5_done` engine hooks.
//!
//! PAL5's script API is table-namespaced (`global.Wait`, `npc.Create`,
//! …) and coroutine-driven (`global.Wait` / `WaitForCameraLerp` yield
//! the script thread). Because Lua 5.0 cannot `yield` across a C-call
//! boundary, `Include`/`CallScript` are implemented in the Lua harness
//! (so the dispatched script's inner `Wait` stays a pure Lua→Lua call),
//! and only the leaf commands are C functions.

use std::cell::RefCell;

use lua50_32_sys::lua_State;

use shared::scripting::lua50_32::Lua5032Vm;

use super::context::Pal5ScriptContext;

/// Lua dispatch harness. Loaded first, before `NewGame`. `global` (and
/// the other namespace tables) already exist here because the C command
/// registration created them. `__pal5_load` returns the loaded script's
/// entry function (or nil), so `CallScript` invokes it as a Lua→Lua call
/// — keeping the inner `Wait` yield legal.
const HARNESS: &str = r#"
local floor = math.floor
function __pal5_mod(a, b)
  return a - floor(a / b) * b
end

function global.Include(id)
  __pal5_load(id)
end

local function call_script(id)
  local f = __pal5_load(id)
  if f then return f() end
end

function global.CallScript(id)
  if __pal5_defer_call(id) == 0 then return call_script(id) end
end

local raw_pal5_dialog = ui.Dialog
function ui.Dialog(a, b, c, d, e, f)
  raw_pal5_dialog(a, b, c, d, e, f)
  while __pal5_dialog_open() == 1 do
    global.Wait(0.05)
  end
end

function ui.Dialog_t(a, b, c, d, e, f)
  return ui.Dialog(a, b, c, d, e, f)
end

local raw_battle_begin = battle.Begin
function battle.Begin(map_id, team_id)
  raw_battle_begin(map_id, team_id)
  global.Wait(0)
end

function global.WaitForNpcPos(handle, x, z)
  while __pal5_npc_at(handle, x, nil, z) == 0 do global.Wait(0.05) end
end

function global.WaitForNpcPos3D(handle, x, y, z)
  while __pal5_npc_at(handle, x, y, z) == 0 do global.Wait(0.05) end
end

function global.WaitForNpcAnim(handle, animation)
  while __pal5_npc_anim_done(handle) == 0 do global.Wait(0.05) end
end

function global.WaitForNpcTurn(handle)
  while __pal5_npc_turn_done(handle) == 0 do global.Wait(0.05) end
end

local raw_head_rot = npc.SetHeadRot
local raw_head_rot_to = npc.SetHeadRotTo
local head_turn_done = npc.__HeadTurnDone
local function wait_for_head_turn(handle, wait)
  if wait and wait ~= 0 then
    while head_turn_done(handle) == 0 do global.Wait(0.05) end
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

function global.WaitForPlayerPos(x, z)
  while __pal5_player_at(x, z) == 0 do global.Wait(0.05) end
end

function global.WaitForCgEnd()
  while __pal5_movie_playing() == 1 do global.Wait(0.05) end
end

function global.WaitForCameraLerp()
  while __pal5_camera_lerp_done() == 0 do global.Wait(0.05) end
end

local raw_map_change = map.Change
function map.Change(variant, map_id)
  local script_id = raw_map_change(variant, map_id)
  if script_id and script_id > 0 then
    global.CallScript(script_id)
  end
end

function __pal5_loop()
  while true do
    local next_id = __pal5_poll_script()
    if next_id and next_id > 0 then
      __pal5_set_script_active(1)
      call_script(next_id)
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

function __pal5_main()
  __pal5_set_script_active(1)
  NewGame()
  __pal5_set_script_active(0)
  __pal5_loop()
end
"#;

macro_rules! borrow_ctx {
    ($state:ident) => {{
        let v = lua50_32_sys::lua_touserdata($state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        &*(v as *const RefCell<Pal5ScriptContext>)
    }};
}

/// Register a namespaced command that maps to a `Pal5ScriptContext`
/// method. Two arms: void (`cmd!(vm, "ns", "Name", rust_fn, a: number)`)
/// and numeric-return (`cmd!(vm, "ns", "Name", rust_fn, ... -> num)`).
macro_rules! cmd {
    ($vm:ident, $ns:expr, $lua:expr, $rust:ident $(, $p:ident : $t:ident)*) => {
        paste::paste! {
            extern "C" fn [<__pal5_ $rust>](state: *mut lua_State) -> i32 {
                unsafe {
                    let context = borrow_ctx!(state);
                    $(
                        let $p = lua50_32_sys::[<lua_to $t>](state, 1);
                        lua50_32_sys::lua_remove(state, 1);
                    )*
                    context.borrow_mut().$rust($($p),*);
                }
                0
            }
            $vm.register_namespaced($ns, $lua, Some([<__pal5_ $rust>]));
        }
    };
    ($vm:ident, $ns:expr, $lua:expr, $rust:ident $(, $p:ident : $t:ident)* => num) => {
        paste::paste! {
            extern "C" fn [<__pal5_ $rust>](state: *mut lua_State) -> i32 {
                unsafe {
                    let context = borrow_ctx!(state);
                    $(
                        let $p = lua50_32_sys::[<lua_to $t>](state, 1);
                        lua50_32_sys::lua_remove(state, 1);
                    )*
                    let ret = context.borrow_mut().$rust($($p),*);
                    lua50_32_sys::lua_pushnumber(state, ret);
                }
                1
            }
            $vm.register_namespaced($ns, $lua, Some([<__pal5_ $rust>]));
        }
    };
}

/// Logged no-op for commands not yet implemented for the bootstrap.
extern "C" fn pal5_stub(_state: *mut lua_State) -> i32 {
    0
}

extern "C" fn pal5_npc_stop_se(state: *mut lua_State) -> i32 {
    unsafe {
        let handle = lua50_32_sys::lua_tonumber(state, 1);
        let effect = (lua50_32_sys::lua_gettop(state) >= 2
            && lua50_32_sys::lua_type(state, 2) != lua50_32_sys::LUA_TNIL as i32)
            .then(|| lua50_32_sys::lua_tonumber(state, 2));
        borrow_ctx!(state).borrow_mut().npc_stop_se(handle, effect);
    }
    0
}

extern "C" fn pal5_defer_call(state: *mut lua_State) -> i32 {
    unsafe {
        let id = lua50_32_sys::lua_tonumber(state, 1) as u32;
        let deferred = borrow_ctx!(state).borrow_mut().defer_script_call(id);
        lua50_32_sys::lua_pushnumber(state, f64::from(u8::from(deferred)));
    }
    1
}

/// `global.Wait(sec)` — yields `sec` to the driver as the sleep time.
extern "C" fn pal5_wait(state: *mut lua_State) -> i32 {
    unsafe {
        let delay = lua50_32_sys::lua_tonumber(state, 1);
        lua50_32_sys::lua_remove(state, 1);
        lua50_32_sys::lua_pushnumber(state, delay);
        lua50_32_sys::lua_yield(state, 1)
    }
}

/// `global.WaitForCameraLerp()` — yields the remaining camera-lerp time.
extern "C" fn pal5_wait_camera_lerp(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let remaining = context.borrow().camera_lerp_remaining();
        lua50_32_sys::lua_pushnumber(state, remaining as f64);
        lua50_32_sys::lua_yield(state, 1)
    }
}

/// `__pal5_done()` — flags the story as finished (the coroutine returns
/// right after, so it is never resumed again).
extern "C" fn pal5_done(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        context.borrow_mut().mark_finished();
    }
    0
}

extern "C" fn pal5_dialog_open(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        lua50_32_sys::lua_pushnumber(
            state,
            context.borrow().dialog_text().is_some() as i32 as f64,
        );
    }
    1
}

extern "C" fn pal5_movie_playing(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        lua50_32_sys::lua_pushnumber(state, context.borrow().is_movie_playing() as i32 as f64);
    }
    1
}

extern "C" fn pal5_npc_at(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let handle = lua50_32_sys::lua_tonumber(state, 1);
        let x = lua50_32_sys::lua_tonumber(state, 2);
        let y = (lua50_32_sys::lua_isnumber(state, 3) != 0)
            .then(|| lua50_32_sys::lua_tonumber(state, 3));
        let z = lua50_32_sys::lua_tonumber(state, 4);
        lua50_32_sys::lua_settop(state, 0);
        let matches = context.borrow().npc_at(handle, x, y, z);
        lua50_32_sys::lua_pushnumber(state, matches as i32 as f64);
    }
    1
}

extern "C" fn pal5_npc_anim_done(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let handle = lua50_32_sys::lua_tonumber(state, 1);
        lua50_32_sys::lua_settop(state, 0);
        lua50_32_sys::lua_pushnumber(
            state,
            context.borrow().npc_animation_done(handle) as i32 as f64,
        );
    }
    1
}

extern "C" fn pal5_npc_turn_done(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let handle = lua50_32_sys::lua_tonumber(state, 1);
        lua50_32_sys::lua_settop(state, 0);
        lua50_32_sys::lua_pushnumber(state, context.borrow().npc_turn_done(handle) as i32 as f64);
    }
    1
}

extern "C" fn pal5_player_at(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let x = lua50_32_sys::lua_tonumber(state, 1);
        let z = lua50_32_sys::lua_tonumber(state, 2);
        lua50_32_sys::lua_settop(state, 0);
        lua50_32_sys::lua_pushnumber(state, context.borrow().player_at(x, z) as i32 as f64);
    }
    1
}

extern "C" fn pal5_camera_lerp_done(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        lua50_32_sys::lua_settop(state, 0);
        lua50_32_sys::lua_pushnumber(state, context.borrow().camera_lerp_done() as i32 as f64);
    }
    1
}

extern "C" fn pal5_poll_script(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let next = context.borrow_mut().take_pending_script().unwrap_or(0);
        lua50_32_sys::lua_settop(state, 0);
        lua50_32_sys::lua_pushnumber(state, next as f64);
    }
    1
}

extern "C" fn pal5_set_script_active(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let active = lua50_32_sys::lua_tonumber(state, 1) != 0.0;
        lua50_32_sys::lua_settop(state, 0);
        context.borrow_mut().set_script_active(active);
    }
    0
}

extern "C" fn pal5_player_get_weapon_model_id(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let role_id = lua50_32_sys::lua_tonumber(state, 1) as i32;
        let [first, second] = context.borrow().player_weapon_models(role_id);
        lua50_32_sys::lua_settop(state, 0);
        lua50_32_sys::lua_pushnumber(state, f64::from(first));
        lua50_32_sys::lua_pushnumber(state, f64::from(second));
    }
    2
}

extern "C" fn pal5_player_get_pos(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let role_id = lua50_32_sys::lua_tonumber(state, 1);
        let (x, y, z) = context.borrow().player_get_pos(role_id);
        lua50_32_sys::lua_settop(state, 0);
        lua50_32_sys::lua_pushnumber(state, x);
        lua50_32_sys::lua_pushnumber(state, y);
        lua50_32_sys::lua_pushnumber(state, z);
    }
    3
}

extern "C" fn pal5_npc_get_at(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let handle = lua50_32_sys::lua_tonumber(state, 1);
        let (dx, dz) = context.borrow().npc_get_at(handle);
        lua50_32_sys::lua_settop(state, 0);
        lua50_32_sys::lua_pushnumber(state, dx);
        lua50_32_sys::lua_pushnumber(state, dz);
    }
    2
}

extern "C" fn pal5_ui_popo_choose(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let top = lua50_32_sys::lua_gettop(state);
        let prompt_id = lua50_32_sys::lua_tonumber(state, 1) as i32;
        let flag_id = lua50_32_sys::lua_tonumber(state, 2) as i32;
        let callback_script_id = lua50_32_sys::lua_tonumber(state, 3).max(0.0) as u32;
        let count = lua50_32_sys::lua_tonumber(state, 4).max(0.0) as i32;
        let mut opt_ids = Vec::new();
        let max_arg = (4 + count).min(top);
        for idx in 5..=max_arg {
            opt_ids.push(lua50_32_sys::lua_tonumber(state, idx) as i32);
        }
        lua50_32_sys::lua_settop(state, 0);
        context
            .borrow_mut()
            .ui_popo_choose(prompt_id, flag_id, callback_script_id, &opt_ids);
    }
    0
}

extern "C" fn pal5_battle_begin(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let battle_map_id = lua50_32_sys::lua_tonumber(state, 1);
        let team_id = lua50_32_sys::lua_tonumber(state, 2);
        lua50_32_sys::lua_settop(state, 0);
        context.borrow_mut().battle_begin(battle_map_id, team_id);
    }
    0
}

// Adapt only the Lua 5.1 conditional form observed in retail source, at the
// line rejected by Lua 5.0. Keep comments, encoding and line numbers intact.
fn legacy_modulo_condition(source: &[u8], diagnostic: &[u8]) -> Option<Vec<u8>> {
    let diagnostic = std::str::from_utf8(diagnostic).ok()?;
    if !diagnostic.ends_with("near `%'") {
        return None;
    }
    let (_, location) = diagnostic.split_once("\"]:")?;
    let line_number: usize = location.split_once(':')?.0.parse().ok()?;
    let mut lines = source.split_inclusive(|&byte| byte == b'\n');
    let line_start: usize = lines
        .by_ref()
        .take(line_number.checked_sub(1)?)
        .map(<[u8]>::len)
        .sum();
    let line = lines.next()?;
    let code = line.splitn(2, |&byte| byte == b'-').next()?;
    let code = std::str::from_utf8(code).ok()?;
    let trimmed = code.trim_start();
    let condition = trimmed.strip_prefix("if ")?;
    let (left, rest) = condition.split_once('%')?;
    let (right, tail) = rest.split_once("==")?;
    let (left, right) = (left.trim(), right.trim());
    let (function, arg) = left.strip_suffix(')')?.split_once('(')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let identifier = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    };
    let (namespace, name) = function.split_once('.')?;
    if !identifier(namespace) || !identifier(name) || !digits(arg.trim()) || !digits(right) {
        return None;
    }
    let expression_start = line_start + code.len() - trimmed.len() + 3;
    let expression_end = line_start + code.len() - tail.len() - 2;
    let mut compatible = source[..expression_start].to_vec();
    compatible.extend_from_slice(format!("__pal5_mod({left}, {right}) ").as_bytes());
    compatible.extend_from_slice(&source[expression_end..]);
    Some(compatible)
}

/// `__pal5_load(id)` — resolve, read (auto-decrypt) and execute a script
/// by id so its functions are defined on the shared state, then push and
/// return its entry function (or nil). Used by the harness'
/// `Include`/`CallScript`.
extern "C" fn pal5_load(state: *mut lua_State) -> i32 {
    unsafe {
        let context = borrow_ctx!(state);
        let id = lua50_32_sys::lua_tonumber(state, 1) as u32;
        lua50_32_sys::lua_remove(state, 1);

        let loaded = {
            let c = context.borrow();
            c.script_index().load_source(c.asset_loader().vfs(), id)
        };
        let (name, source) = match loaded {
            Ok(x) => x,
            Err(e) => {
                log::error!("PAL5: __pal5_load({}) failed: {}", id, e);
                lua50_32_sys::lua_pushnil(state);
                return 1;
            }
        };

        let cname = std::ffi::CString::new(name.clone()).unwrap();
        let chunk_name = std::ffi::CString::new(format!("script:{}", name)).unwrap();
        let compile = |source: &[u8]| {
            lua50_32_sys::luaL_loadbuffer(
                state,
                source.as_ptr().cast(),
                source.len(),
                chunk_name.as_ptr(),
            )
        };
        let mut ret = compile(&source);
        if ret > 0 {
            let message = lua50_32_sys::lua_tostring(state, -1);
            if !message.is_null()
                && let Some(source) =
                    legacy_modulo_condition(&source, std::ffi::CStr::from_ptr(message).to_bytes())
            {
                lua50_32_sys::lua_settop(state, -2);
                ret = compile(&source);
            }
        }
        if ret > 0 {
            let message = lua50_32_sys::lua_tostring(state, -1);
            if message.is_null() {
                log::error!("PAL5: loadbuffer({name}) failed: {ret}");
            } else {
                log::error!(
                    "PAL5: loadbuffer({name}): {}",
                    std::ffi::CStr::from_ptr(message).to_string_lossy()
                );
            }

            #[cfg(test)]
            mod tests {
                use super::legacy_modulo_condition;

                #[test]
                fn adapts_only_the_rejected_modulo_condition() {
                    let source =
                        b"-- if x.y(1)%2==0 then\r\n\tif x.y(3) % 4 == 1 then -- \xff\r\nend";
                    let diagnostic = b"[string \"script:test\"]:2: `then' expected near `%'";
                    assert_eq!(
                        legacy_modulo_condition(source, diagnostic).unwrap(),
                        b"-- if x.y(1)%2==0 then\r\n\tif __pal5_mod(x.y(3), 4) == 1 then -- \xff\r\nend"
                    );
                    assert!(
                        legacy_modulo_condition(b"\nif x.y(3) + 1 % 4 == 1 then", diagnostic)
                            .is_none()
                    );
                }
            }
            lua50_32_sys::lua_settop(state, -2);
            lua50_32_sys::lua_pushnil(state);
            return 1;
        }
        // Execute the chunk to define its functions (no yield here).
        let call = lua50_32_sys::lcall(state, 0, 0);
        if call > 0 {
            log::error!("PAL5: exec({}) failed: {}", name, call);
            lua50_32_sys::lua_pushnil(state);
            return 1;
        }

        // Push the entry function (file stem); nil if there is none
        // (e.g. the `macro` include defines many helpers, no `macro()`).
        lua50_32_sys::lgetglobal(state, cname.as_ptr());
        if lua50_32_sys::lua_type(state, -1) != lua50_32_sys::LUA_TFUNCTION as i32 {
            lua50_32_sys::lua_settop(state, lua50_32_sys::lua_gettop(state) - 1);
            lua50_32_sys::lua_pushnil(state);
        }
        1
    }
}

/// Build the PAL5 VM: register every first-segment command (essentials
/// real, the rest logged stubs), then load the dispatch harness. The
/// caller loads `NewGame` and sets `__pal5_main` as the entry.
pub fn create_lua_vm(
    context: std::rc::Rc<RefCell<Pal5ScriptContext>>,
) -> anyhow::Result<Lua5032Vm<Pal5ScriptContext>> {
    let prequel = context.borrow().game() == shared::GameType::PAL5Q;
    let vm = Lua5032Vm::create(context);

    // Engine hooks used by the harness.
    vm.register("__pal5_load", Some(pal5_load));
    vm.register("__pal5_defer_call", Some(pal5_defer_call));
    vm.register("__pal5_done", Some(pal5_done));
    vm.register("__pal5_dialog_open", Some(pal5_dialog_open));
    vm.register("__pal5_movie_playing", Some(pal5_movie_playing));
    vm.register("__pal5_npc_at", Some(pal5_npc_at));
    vm.register("__pal5_npc_anim_done", Some(pal5_npc_anim_done));
    vm.register("__pal5_npc_turn_done", Some(pal5_npc_turn_done));
    vm.register("__pal5_player_at", Some(pal5_player_at));
    vm.register("__pal5_camera_lerp_done", Some(pal5_camera_lerp_done));
    vm.register("__pal5_poll_script", Some(pal5_poll_script));
    vm.register("__pal5_set_script_active", Some(pal5_set_script_active));

    // Coroutine yields.
    vm.register_namespaced("global", "Wait", Some(pal5_wait));
    vm.register_namespaced("global", "WaitForCameraLerp", Some(pal5_wait_camera_lerp));

    // ---- global ----
    cmd!(vm, "global", "Print", global_print, t: string);
    cmd!(vm, "global", "BeginScene", global_begin_scene, a: number);
    cmd!(vm, "global", "EndScene", global_end_scene);
    cmd!(vm, "global", "SetWideScreen", global_set_wide_screen, a: number);
    cmd!(vm, "global", "PlayMusic", global_play_music, a: number, b: number);
    cmd!(vm, "global", "GetMusicID", global_get_music_id => num);
    cmd!(vm, "global", "GetGameStat", global_get_game_stat => num);
    cmd!(vm, "global", "GetGameMode", global_get_game_mode => num);
    if prequel {
        cmd!(vm, "global", "GetGameCycle", global_get_game_cycle => num);
        cmd!(vm, "global", "SetGameCycle", global_set_game_cycle, cycle: number);
        cmd!(vm, "global", "Restart", global_restart);
    } else {
        vm.register_namespaced("global", "Restart", Some(pal5_stub));
    }
    cmd!(vm, "global", "AddTimer", global_add_timer, delay: number, script: number);
    cmd!(vm, "global", "ClearTimer", global_clear_timer);
    cmd!(vm, "global", "MusicFadeIn", global_music_fade_in, a: number);
    cmd!(vm, "global", "MusicFadeOut", global_music_fade_out, a: number);
    cmd!(vm, "global", "PlaySound", global_play_sound, a: number, b: number);
    cmd!(vm, "global", "StopLastSound", global_stop_last_sound);
    cmd!(vm, "global", "PlayCg", global_play_cg, a: number);

    // ---- flag ----
    cmd!(vm, "flag", "SetValue", flag_set_value, a: number, b: number);
    cmd!(vm, "flag", "GetValue", flag_get_value, a: number => num);

    // ---- player ----
    cmd!(vm, "player", "Create", player_create, a: number, b: number, c: number);
    cmd!(vm, "player", "Add", player_add, a: number);
    cmd!(vm, "player", "SetPos", player_set_pos, a: number, b: number);
    cmd!(vm, "player", "SetAt", player_set_at, a: number, b: number, c: number);
    cmd!(vm, "player", "SetAtPos", player_set_at_pos, a: number, b: number, c: number);
    cmd!(vm, "player", "Control", player_control, a: number);
    cmd!(vm, "player", "Stop", player_stop);
    cmd!(vm, "player", "MoveTo", player_move_to, a: number, b: number);
    cmd!(vm, "player", "MoveBackTo", player_move_back_to, a: number, b: number, c: number);
    vm.register_namespaced("player", "GetPos", Some(pal5_player_get_pos));
    cmd!(vm, "player", "GetLevel", player_get_level, a: number => num);
    cmd!(vm, "player", "SetAnim", player_set_anim, a: number, b: number);
    cmd!(vm, "player", "GetMainPlayer", player_get_main_player => num);
    cmd!(vm, "player", "SetMainPlayer", player_set_main_player, a: number);
    cmd!(vm, "player", "SetVisible", player_set_visible, a: number, b: number);
    cmd!(vm, "player", "SetWeapon", player_set_weapon, item: number, role: number);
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
    cmd!(vm, "player", "AddMagic", player_add_magic, a: number);
    vm.register_namespaced(
        "player",
        "GetWeaponModelID",
        Some(pal5_player_get_weapon_model_id),
    );

    // ---- npc ----
    cmd!(vm, "npc", "Create", npc_create, a: number, b: number, c: number, d: number);
    cmd!(vm, "npc", "CreateSE", npc_create_se, handle: number, effect: number);
    vm.register_namespaced("npc", "StopSE", Some(pal5_npc_stop_se));
    cmd!(vm, "npc", "ScaleTo", npc_scale_to, handle: number, percent: number, seconds: number);
    cmd!(vm, "npc", "SetPatrolType", npc_set_patrol_type, handle: number, mode: number);
    cmd!(vm, "npc", "AddPatrolPoint", npc_add_patrol_point, handle: number, x: number, z: number, dwell: number);
    cmd!(vm, "npc", "AddRefItem", npc_add_ref_item, handle: number, socket: number, model: number);
    cmd!(vm, "npc", "RemoveRefItem", npc_remove_ref_item, handle: number, socket: number);
    cmd!(vm, "npc", "CreateFloat", npc_create_float, a: number, b: number, c: number, d: number, e: number);
    cmd!(vm, "npc", "CreateMonster", npc_create_monster, a: number, b: number, c: number, d: number);
    cmd!(vm, "npc", "CreateObject", npc_create_object, a: number, b: number, c: number, d: number, e: number);
    cmd!(vm, "npc", "CreateChest", npc_create_chest, a: number, b: number, c: number, d: number);
    cmd!(vm, "npc", "SetPos", npc_set_pos, a: number, b: number, c: number);
    cmd!(vm, "npc", "SetPos3D", npc_set_pos_3d, a: number, b: number, c: number, d: number);
    cmd!(vm, "npc", "MoveTo", npc_move_to, a: number, b: number, c: number);
    cmd!(vm, "npc", "RunTo", npc_run_to, a: number, b: number, c: number);
    cmd!(vm, "npc", "MoveBackTo", npc_move_back_to, a: number, b: number, c: number);
    cmd!(vm, "npc", "DashTo", npc_dash_to, a: number, b: number, c: number);
    cmd!(vm, "npc", "Stop", npc_stop, a: number);
    cmd!(vm, "npc", "SetVisible", npc_set_visible, a: number, b: number);
    cmd!(vm, "npc", "Destroy", npc_destroy, a: number);
    cmd!(vm, "npc", "IsCreated", npc_is_created, a: number => num);
    cmd!(vm, "npc", "SetAt", npc_set_at, a: number, b: number, c: number);
    cmd!(vm, "npc", "SetAtPos", npc_set_at_pos, a: number, b: number, c: number);
    cmd!(vm, "npc", "SetHeadRot", npc_set_head_rot,
        handle: number, x: number, y: number, speed: number);
    cmd!(vm, "npc", "SetHeadRotTo", npc_set_head_rot_to,
        handle: number, target: number, speed: number);
    cmd!(vm, "npc", "__HeadTurnDone", npc_head_turn_done, handle: number => num);
    cmd!(vm, "npc", "TurnToPlayer", npc_turn_to_player, a: number);
    cmd!(vm, "npc", "GetCurrentID", npc_get_current_id => num);
    vm.register_namespaced("npc", "GetAt", Some(pal5_npc_get_at));
    cmd!(vm, "npc", "SetAnim", npc_set_anim, a: number, b: number);
    cmd!(vm, "npc", "AddAnimChain", npc_add_anim_chain, a: number, b: number, c: number);
    cmd!(vm, "npc", "TurnTo", npc_turn_to, a: number, b: number, c: number);
    cmd!(vm, "npc", "TurnToNpc", npc_turn_to_npc, a: number, b: number);
    cmd!(vm, "npc", "TurnToPos", npc_turn_to_pos, a: number, b: number, c: number);
    cmd!(vm, "npc", "SetSpeed", npc_set_speed, a: number, b: number);
    cmd!(vm, "npc", "FloatTo", npc_float_to, a: number, b: number, c: number, d: number);

    // ---- camera ----
    cmd!(vm, "camera", "ChangeCameraStatic", camera_change_static,
        a: number, b: number, c: number, d: number, e: number, f: number);
    cmd!(vm, "camera", "ChangeCameraStaticEye", camera_change_static_eye,
        a: number, b: number, c: number, d: number, e: number, f: number);
    cmd!(vm, "camera", "ChangeCameraStaticToNpc", camera_change_static_to_npc,
        a: number, b: number, c: number, d: number);
    cmd!(vm, "camera", "ChangeCameraPath", camera_change_path, a: string, b: string);
    cmd!(vm, "camera", "ChangeCameraFixDegree", camera_change_fix_degree, a: number, b: number, c: number);
    cmd!(vm, "camera", "Save", camera_save);
    cmd!(vm, "camera", "Resume", camera_resume);
    cmd!(vm, "camera", "ChangeCameraBindNpc", camera_change_bind_npc,
        a: number, b: number, c: number, d: number);
    cmd!(vm, "camera", "SetBindNpcOffset", camera_set_bind_npc_offset,
        a: number, b: number, c: number);
    cmd!(vm, "camera", "ResetLerp", camera_reset_lerp, a: number);
    cmd!(vm, "camera", "ResetLerpS", camera_reset_lerp_speed, a: number);
    cmd!(vm, "camera", "ChangeCameraFree", camera_change_free);

    // ---- effect ----
    cmd!(vm, "effect", "FadeIn", effect_fade_in, a: number, b: number);
    cmd!(vm, "effect", "FadeOut", effect_fade_out, a: number, b: number);
    cmd!(vm, "effect", "FadeInWhite", effect_fade_in_white, a: number, b: number);
    cmd!(vm, "effect", "FadeOutWhite", effect_fade_out_white, a: number, b: number);

    // ---- ui ----
    cmd!(vm, "ui", "Dialog", ui_dialog,
        a: number, b: number, c: number, d: number, e: number, f: number);
    cmd!(vm, "ui", "Dialog_t", ui_dialog_t,
        a: number, b: number, c: number, d: number, e: number, f: number);
    cmd!(vm, "ui", "DialogChoose", ui_dialog_choose,
        a: number, b: number, c: number, d: number, e: number, f: number);
    vm.register_namespaced("ui", "PopoChoose", Some(pal5_ui_popo_choose));
    cmd!(vm, "ui", "Message", ui_message, t: string);
    cmd!(vm, "ui", "CloseStartMenu", ui_close_start_menu);
    cmd!(vm, "ui", "ShowModelDlg", ui_show_model_dialog);
    cmd!(vm, "ui", "SetDialogFontSize", ui_set_dialog_font_size, a: number);

    // ---- map ----
    cmd!(vm, "map", "CreateNameSE", map_create_name_se, a: number);
    cmd!(vm, "map", "ChangeNoScript", map_change_no_script, a: number, b: number);
    cmd!(vm, "map", "Change", map_change, a: number, b: number => num);
    cmd!(vm, "map", "GetCurrentMapID", map_get_current_map_id => num);
    cmd!(vm, "map", "SetViewRange", map_set_view_range, a: number);
    cmd!(vm, "map", "AddEvent", map_add_event,
        a: number, b: number, c: number, d: number, e: number);
    cmd!(vm, "map", "Weather", map_weather, a: number, b: number, c: number);
    cmd!(vm, "map", "SetGrassColor", map_set_grass_color, r: number, g: number, b: number);

    // ---- battle ----
    vm.register_namespaced("battle", "Begin", Some(pal5_battle_begin));
    cmd!(vm, "battle", "GetRndNumber", battle_get_rnd_number, min: number, max: number => num);

    // ---- stubs (logged no-ops for deferred systems) ----
    for (ns, name) in STUBS {
        vm.register_namespaced(ns, name, Some(pal5_stub));
    }

    vm.load_chunk(HARNESS.as_bytes(), "pal5_harness")?;
    Ok(vm)
}

/// Commands registered as no-ops for deferred gameplay systems. They
/// MUST still be registered so scripts don't hit `call nil`.
const STUBS: &[(&str, &str)] = &[
    // global extras.
    ("global", "SetMotionSpeed"),
    ("global", "ClearSE"),
    ("global", "CreateSE"),
    ("global", "CreateSERot"),
    ("global", "EndSceu67ne"),
    ("global", "PlaySoundLoop"),
    ("global", "Print"),
    ("global", "SetSoundVolume"),
    ("global", "WaitForNpcDisappear"),
    // player grants / stats / lighting.
    ("player", "AddEquip"),
    ("player", "AddFormula"),
    ("player", "ChangeLevel"),
    ("player", "ChangeMP"),
    ("player", "ChangeHP"),
    ("player", "AutoSave"),
    ("player", "CreateSE"),
    ("player", "SetMoveMode"),
    ("player", "SetSpeed"),
    ("player", "SetXiuWei"),
    // npc AI / collision / attachments / props.
    ("npc", "Follow"),
    ("npc", "SetFollowDist"),
    ("npc", "CreateScaledSE"),
    ("npc", "CreateMonster"),
    ("npc", "CreateObject"),
    ("npc", "Disable"),
    ("npc", "Enable"),
    ("npc", "SetAnimSpeed"),
    ("npc", "SetAppear"),
    ("npc", "SetCollisionType"),
    ("npc", "SetFightSpace"),
    ("npc", "SetRefreshTime"),
    ("npc", "SetRot"),
    ("npc", "SetSEVisible"),
    ("npc", "SetViewSpace"),
    // camera extras.
    ("camera", "Shake"),
    // map / effect / ui extras.
    ("map", "ChangeFog"),
    ("map", "EnablePreLight"),
    ("map", "SceneEffect"),
    ("map", "SetAmbColor"),
    ("map", "SetDirColor"),
    ("effect", "BlackWhite"),
    ("effect", "Clear"),
    ("effect", "Heat"),
    ("effect", "MotionBlur"),
    ("effect", "Sepia"),
    ("effect", "SetFilterTexture"),
    ("effect", "Transition"),
    ("ui", "CloseFan"),
    ("ui", "CloseSmallRender"),
    ("ui", "MirrorPic"),
    ("ui", "AddQuest"),
    ("ui", "FinishQuest"),
    ("ui", "Popo"),
    ("ui", "Popo_Auto"),
    ("ui", "SetSmallRenderPos"),
    ("ui", "ShowHelpDlg"),
    ("ui", "ShowSmallRender"),
    ("ui", "ShowTimerDlg"),
    ("ui", "ShowWorldMap"),
];
