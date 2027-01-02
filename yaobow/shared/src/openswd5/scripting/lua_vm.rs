use std::{cell::RefCell, rc::Rc};

use lua50_32_sys::lua_State;

use crate::scripting::lua50_32::Lua5032Vm;

use super::super::asset_loader::AssetLoader;
use super::SWD5Context;

macro_rules! def_func {
    ($vm: ident, $fn_name: ident $(, [$state: ident])? $(, $param_names: ident : $param_types: ident)* $(-> $ret_type: ident)?) => {
        paste::paste! {
            extern "C" fn $fn_name(state: *mut lua_State) -> i32 {
                unsafe {
                    let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);

                    let context = &*(v as *const RefCell<SWD5Context>);
                    $(let $state = state;)?
                    $(let $param_names = lua50_32_sys::[<lua_to $param_types>](state, 1);lua50_32_sys::lua_remove(state, 1);)*

                    let mut context = context.borrow_mut();
                    let _ret = context.$fn_name(
                        $($state,)?
                        $($param_names),*
                    );

                    $(lua50_32_sys::[<lua_push $ret_type>](state, _ret.into());)?
                }

                let _ret = 0;
                $(stringify!($ret_type); let _ret = 1;)?

                _ret
            }

            $vm.register(stringify!($fn_name), Some($fn_name));
        }
    };
}

pub fn create_lua_vm(
    asset_loader: &Rc<AssetLoader>,
    context: Rc<RefCell<SWD5Context>>,
) -> anyhow::Result<Lua5032Vm<SWD5Context>> {
    let script = asset_loader.load_main_script()?;
    let vm = Lua5032Vm::new(script, "initiatelua", context)?;

    def_func!(vm, isfon, f: number -> number);
    def_func!(vm, fon, f: number);
    def_func!(vm, foff, f: number);
    def_func!(vm, lock_player, f: number);
    def_func!(vm, dark, speed: number);
    def_func!(vm, undark, speed: number);
    vm.register("sleep", Some(sleep));
    def_func!(vm, chang_map, map: number, x: number, y: number, z: number);
    def_func!(vm, iscamera_run -> number);
    def_func!(vm, camera_mode, f: number);
    def_func!(vm, story_music_off, f1: number, f2: number);
    def_func!(vm, story_music, music_id: number, f2: number, f3: number, f4: number, f5: number, f6: number);
    def_func!(vm, chang_role_map, role_id: number, map_id: number, x: number, y: number, z: number);
    def_func!(vm, set_motion, role_id: number, motion_id: number);
    def_func!(vm, isrole_motion, role_id: number -> number);
    def_func!(vm, set_walks, role_id: number, speed: number);
    def_func!(vm, hide_role, role_id: number, visible: number);
    vm.register("set_dir", Some(set_dir_lua));
    def_func!(vm, isrole_rot, role_id: number -> number);
    def_func!(vm, role_goto, role_id: number, x: number, y: number, z: number, mode: number);
    def_func!(vm, isrole_goto, role_id: number -> number);
    def_func!(vm, stop_role_goto, role_id: number);
    def_func!(vm, set_role_pos, role_id: number, x: number, y: number, z: number);
    vm.register("get_role_pos", Some(get_role_pos_lua));
    def_func!(vm, get_role_nowdir, role_id: number -> number);
    def_func!(vm, get_role_changedir, role_id: number, target_role_id: number -> number);
    vm.register("set_role_watch_role", Some(set_role_watch_role_lua));
    def_func!(vm, set_role_watch_move, role_id: number, mode: number);
    def_func!(vm, set_role_watch_back, role_id: number);
    vm.register("use_role_weapon", Some(use_role_weapon_lua));
    vm.register("set_role_weapon", Some(set_role_weapon_lua));
    def_func!(vm, get_role_weapon, role_id: number -> number);
    def_func!(vm, is_role_weapon, role_id: number -> number);
    def_func!(vm, hide_trap, trap_id: number, flag: number);
    def_func!(vm, set_trap_pos, trap_id: number, x: number, y: number, z: number);
    vm.register("get_trap_pos", Some(get_trap_pos_lua));
    def_func!(vm, set_trap_dir, trap_id: number, dir: number, isslow: number);
    def_func!(vm, set_trap_motion, trap_id: number, motion_id: number);
    def_func!(vm, is_trap_motion, trap_id: number -> number);
    def_func!(vm, get_trap_changedir, role_id: number, trap_id: number -> number);
    def_func!(vm, add_fight_team, role_id: number);
    def_func!(vm, move_fight_team, role_id: number);
    def_func!(vm, isin_fight_team, role_id: number -> number);
    def_func!(vm, additem, item_id: number, count: number);
    def_func!(vm, deleteitem, item_id: number, count: number);
    def_func!(vm, checkitem, item_id: number -> number);
    vm.register("get_item_name", Some(get_item_name_lua));
    def_func!(vm, scene_music, map_id: number, first: number, second: number, mode: number);
    def_func!(vm, scene_music_off, fade: number);
    def_func!(vm, story_fadetime, time: number);
    def_func!(vm, random, bound: number -> number);
    def_func!(vm, restore_team);
    def_func!(vm, restore_passion);
    def_func!(vm, set_fightmode, a: number, b: number);
    def_func!(vm, call_fight, battle_id: number);
    def_func!(vm, npcmsg, role_id: number, name: string, text: string);
    def_func!(vm, showmsg, text: string);
    def_func!(vm, mapmsg, map_id: number, mode: number);
    def_func!(vm, selmsg, count: number, prompt: string);
    def_func!(vm, setselect, answer_id: number, label: string);
    def_func!(vm, getselectanwser -> number);
    def_func!(vm, get_mainrole -> number);
    vm.register("get_rolename", Some(get_rolename));
    def_func!(vm, play_sound, sound_id: number, volume: number);
    def_func!(vm, storymsg, text: string);
    def_func!(vm, storymsgpos, text: string, x: number, y: number);
    def_func!(vm, talkmsg, name: string, text: string);
    def_func!(vm, missionmsg, mission_id: number, mode: number);
    def_func!(vm, anykey -> number);
    def_func!(vm, openstorypic, pic_id: number);
    def_func!(vm, intromsg, pic_id: number, x: number, y: number);
    def_func!(vm, stop_sound, sound_id: number);
    def_func!(vm, closestorypic);
    def_func!(vm, play_movie, id: number);
    def_func!(vm, is_play_movie -> number);
    def_func!(vm, set_camera_src_pos, x: number, y: number, z: number);
    def_func!(vm, set_camera_pos, x: number, y: number, z: number);
    def_func!(vm, chang_camera_view, dx: number, dy: number, dis: number, time: number);
    def_func!(vm, chang_camera_rot, dx: number, dy: number, speed: number);
    def_func!(vm, set_role_face_motion, role: number, face_motion: number);
    vm.register("bigmap_open", Some(bigmap_open_lua));
    def_func!(vm, bigmap_close);
    def_func!(vm, bigmap_getdest -> number);

    if asset_loader.game() == crate::GameType::SWD5 {
        def_func!(vm, set_role_face, role: number, face: number);
        def_func!(vm, chang_camera_pos, x: number, y: number, z: number, time: number);
        def_func!(vm, camera_return);
    }

    if asset_loader.game() == crate::GameType::SWDCF {
        def_func!(vm, storymsganypos, text: string, x: number, y: number);
        def_func!(vm, isopenmainmenu, allowed: number);
        def_func!(vm, resetkeypress);
        def_func!(vm, setpicbg, id: number);
        def_func!(vm, closeplaystory);
        def_func!(vm, set2dpos, id: number, x: number, y: number);
        def_func!(vm, set2dalpha, id: number, alpha: number);
        def_func!(vm, setalph_pic, id: number, from: number, to: number, step: number, ticks: number);
        def_func!(vm, play_pic, id: number);
        def_func!(vm, isplayend, id: number -> number);
        def_func!(vm, setchbg, id: number, kind: number, step: number, keep_pictures: number);
        def_func!(vm, playchbg);
        def_func!(vm, ischbgend -> number);
    }

    Ok(vm)
}

/// Names registered into the Lua global table by [`create_lua_vm`],
/// plus the Lua 5.0 standard-library entries opened by
/// [`Lua5032Vm::new`]. `/v1/script/globals` filters these out so the
/// response carries only the game's own plot state.
///
/// Keep in sync with the `def_func!` / `vm.register` calls above.
pub const RESERVED_GLOBAL_NAMES: &[&str] = &[
    // Host functions registered by `create_lua_vm`.
    "scene_music_off",
    "isopenmainmenu",
    "resetkeypress",
    "setpicbg",
    "closeplaystory",
    "set2dpos",
    "set2dalpha",
    "setalph_pic",
    "play_pic",
    "isplayend",
    "setchbg",
    "playchbg",
    "ischbgend",
    "isfon",
    "fon",
    "foff",
    "lock_player",
    "dark",
    "undark",
    "sleep",
    "chang_map",
    "iscamera_run",
    "camera_mode",
    "story_music_off",
    "story_music",
    "chang_role_map",
    "set_motion",
    "isrole_motion",
    "set_walks",
    "hide_role",
    "set_dir",
    "isrole_rot",
    "role_goto",
    "isrole_goto",
    "stop_role_goto",
    "set_role_pos",
    "get_role_pos",
    "get_role_nowdir",
    "get_role_changedir",
    "set_role_watch_role",
    "set_role_watch_move",
    "set_role_watch_back",
    "use_role_weapon",
    "set_role_weapon",
    "get_role_weapon",
    "is_role_weapon",
    "hide_trap",
    "set_trap_pos",
    "get_trap_pos",
    "set_trap_dir",
    "set_trap_motion",
    "is_trap_motion",
    "get_trap_changedir",
    "add_fight_team",
    "move_fight_team",
    "isin_fight_team",
    "additem",
    "deleteitem",
    "checkitem",
    "get_item_name",
    "scene_music",
    "story_fadetime",
    "random",
    "restore_team",
    "restore_passion",
    "set_fightmode",
    "call_fight",
    "npcmsg",
    "showmsg",
    "mapmsg",
    "selmsg",
    "setselect",
    "getselectanwser",
    "get_mainrole",
    "get_rolename",
    "play_sound",
    "storymsg",
    "storymsgpos",
    "storymsganypos",
    "talkmsg",
    "missionmsg",
    "anykey",
    "openstorypic",
    "intromsg",
    "stop_sound",
    "closestorypic",
    "play_movie",
    "is_play_movie",
    "set_camera_src_pos",
    "set_camera_pos",
    "chang_camera_view",
    "chang_camera_rot",
    "set_role_face_motion",
    "set_role_face",
    "chang_camera_pos",
    "camera_return",
    "bigmap_open",
    "bigmap_close",
    "bigmap_getdest",
    // Lua 5.0 stdlib (base / table / io / string / math / debug / loadlib).
    "_G",
    "_LOADED",
    "_REQUIREDNAME",
    "_TRACEBACK",
    "_VERSION",
    "LUA_PATH",
    "assert",
    "collectgarbage",
    "coroutine",
    "debug",
    "dofile",
    "error",
    "gcinfo",
    "getfenv",
    "getmetatable",
    "io",
    "ipairs",
    "loadfile",
    "loadlib",
    "loadstring",
    "math",
    "newproxy",
    "next",
    "os",
    "pairs",
    "pcall",
    "print",
    "rawequal",
    "rawget",
    "rawset",
    "require",
    "select",
    "setfenv",
    "setmetatable",
    "string",
    "table",
    "tonumber",
    "tostring",
    "type",
    "unpack",
    "xpcall",
];

extern "C" fn sleep(state: *mut lua_State) -> i32 {
    unsafe {
        let delay = lua50_32_sys::lua_tonumber(state, 1);
        lua50_32_sys::lua_remove(state, 1);
        lua50_32_sys::lua_pushnumber(state, delay);
        lua50_32_sys::lua_yield(state, 1)
    }
}

extern "C" fn bigmap_open_lua(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let nargs = lua50_32_sys::lua_gettop(state);
        let arg = |idx: i32| {
            if nargs >= idx {
                lua50_32_sys::lua_tonumber(state, idx)
            } else {
                0.
            }
        };
        let origin = arg(1);
        let slots = [arg(2), arg(3), arg(4), arg(5), arg(6), arg(7), arg(8)];
        lua50_32_sys::lua_settop(state, 0);
        context.borrow_mut().bigmap_open(origin, slots);
    }
    0
}

extern "C" fn get_rolename(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let role_id = lua50_32_sys::lua_tonumber(state, 1) as i32;
        lua50_32_sys::lua_remove(state, 1);
        let name = context.borrow().role_name_big5(role_id);
        lua50_32_sys::lua_pushstring(state, name.as_ptr());
    }
    1
}

extern "C" fn set_dir_lua(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let nargs = lua50_32_sys::lua_gettop(state);
        let role_id = lua50_32_sys::lua_tonumber(state, 1);
        let dir = lua50_32_sys::lua_tonumber(state, 2);
        let isslow = if nargs >= 3 {
            lua50_32_sys::lua_tonumber(state, 3)
        } else {
            0.
        };
        lua50_32_sys::lua_settop(state, 0);
        context.borrow_mut().set_dir(role_id, dir, isslow);
    }
    0
}

extern "C" fn set_role_watch_role_lua(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let nargs = lua50_32_sys::lua_gettop(state);
        let role_id = lua50_32_sys::lua_tonumber(state, 1);
        let target_id = lua50_32_sys::lua_tonumber(state, 2);
        let mode = if nargs >= 3 {
            lua50_32_sys::lua_tonumber(state, 3)
        } else {
            0.
        };
        lua50_32_sys::lua_settop(state, 0);
        context
            .borrow_mut()
            .set_role_watch_role(role_id, target_id, mode);
    }
    0
}

extern "C" fn set_role_weapon_lua(state: *mut lua_State) -> i32 {
    unsafe { role_weapon_lua(state, SWD5Context::set_role_weapon) }
}

extern "C" fn use_role_weapon_lua(state: *mut lua_State) -> i32 {
    unsafe { role_weapon_lua(state, SWD5Context::use_role_weapon) }
}

unsafe fn role_weapon_lua(
    state: *mut lua_State,
    command: fn(&mut SWD5Context, f64, f64, f64),
) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let arg = |index| lua50_32_sys::lua_tonumber(state, index);
        command(&mut context.borrow_mut(), arg(1), arg(2), arg(3));
    }
    0
}

extern "C" fn get_role_pos_lua(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let role_id = lua50_32_sys::lua_tonumber(state, 1) as i32;
        lua50_32_sys::lua_settop(state, 0);
        let pos = context.borrow().get_role_pos_vec(role_id);
        lua50_32_sys::lua_pushnumber(state, pos.x as f64);
        lua50_32_sys::lua_pushnumber(state, pos.y as f64);
        lua50_32_sys::lua_pushnumber(state, pos.z as f64);
    }
    3
}

extern "C" fn get_trap_pos_lua(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let trap_id = lua50_32_sys::lua_tonumber(state, 1) as i32;
        lua50_32_sys::lua_settop(state, 0);
        let pos = context.borrow().get_trap_pos_vec(trap_id);
        lua50_32_sys::lua_pushnumber(state, pos.x as f64);
        lua50_32_sys::lua_pushnumber(state, pos.y as f64);
        lua50_32_sys::lua_pushnumber(state, pos.z as f64);
    }
    3
}

extern "C" fn get_item_name_lua(state: *mut lua_State) -> i32 {
    unsafe {
        let v = lua50_32_sys::lua_touserdata(state, lua50_32_sys::LUA_GLOBALSINDEX - 1);
        let context = &*(v as *const RefCell<SWD5Context>);
        let item_id = lua50_32_sys::lua_tonumber(state, 1) as i32;
        lua50_32_sys::lua_settop(state, 0);
        let name = context.borrow().item_name_big5(item_id);
        lua50_32_sys::lua_pushstring(state, name.as_ptr());
    }
    1
}
