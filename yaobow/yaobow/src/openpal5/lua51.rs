use std::{cell::RefCell, ffi::CString, ptr::NonNull, rc::Rc};

use anyhow::{Result, bail, ensure};

pub(super) mod ffi {
    use std::ffi::{CStr, c_char, c_int, c_void};

    pub use mlua_sys::{
        LUA_GLOBALSINDEX, LUA_TFUNCTION, LUA_TNIL, LUA_YIELD, lua_CFunction, lua_Number, lua_State,
    };
    pub const CONTEXT_UPVALUE: c_int = mlua_sys::lua_upvalueindex(1);

    // Use mlua-sys's Lua 5.1 ABI types with the private symbols built by
    // lua51_build.rs. Never call mlua-sys's unprefixed entry points here.
    macro_rules! prefixed {
        ($(fn $name:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty)?;)*) => {
            unsafe extern "C-unwind" {
                $(
                    #[link_name = concat!("yaobow_lua51_", stringify!($name))]
                    pub fn $name($($arg: $ty),*) $(-> $ret)?;
                )*
            }
        };
    }

    prefixed! {
        fn luaL_newstate() -> *mut lua_State;
        fn luaL_openlibs(state: *mut lua_State);
        fn lua_close(state: *mut lua_State);
        fn lua_newthread(state: *mut lua_State) -> *mut lua_State;
        fn luaL_loadbuffer(state: *mut lua_State, bytes: *const c_char, len: usize, name: *const c_char) -> c_int;
        fn lua_pcall(state: *mut lua_State, args: c_int, results: c_int, error_handler: c_int) -> c_int;
        fn lua_resume(state: *mut lua_State, args: c_int) -> c_int;
        fn lua_yield(state: *mut lua_State, results: c_int) -> c_int;
        fn lua_gettop(state: *mut lua_State) -> c_int;
        fn lua_settop(state: *mut lua_State, index: c_int);
        fn lua_remove(state: *mut lua_State, index: c_int);
        fn lua_type(state: *mut lua_State, index: c_int) -> c_int;
        fn lua_isnumber(state: *mut lua_State, index: c_int) -> c_int;
        fn lua_tonumber(state: *mut lua_State, index: c_int) -> lua_Number;
        fn lua_touserdata(state: *mut lua_State, index: c_int) -> *mut c_void;
        fn lua_tolstring(state: *mut lua_State, index: c_int, len: *mut usize) -> *const c_char;
        fn lua_pushnumber(state: *mut lua_State, number: lua_Number);
        fn lua_pushlstring(state: *mut lua_State, bytes: *const c_char, len: usize);
        fn lua_pushboolean(state: *mut lua_State, value: c_int);
        fn lua_pushnil(state: *mut lua_State);
        fn lua_pushlightuserdata(state: *mut lua_State, data: *mut c_void);
        fn lua_pushcclosure(state: *mut lua_State, function: lua_CFunction, upvalues: c_int);
        fn lua_createtable(state: *mut lua_State, array: c_int, hash: c_int);
        fn lua_getfield(state: *mut lua_State, index: c_int, name: *const c_char);
        fn lua_setfield(state: *mut lua_State, index: c_int, name: *const c_char);
    }

    pub unsafe fn get_global(state: *mut lua_State, name: *const c_char) {
        unsafe { lua_getfield(state, LUA_GLOBALSINDEX, name) }
    }

    pub unsafe fn lua_tostring(state: *mut lua_State, index: c_int) -> *const c_char {
        unsafe { lua_tolstring(state, index, std::ptr::null_mut()) }
    }

    pub unsafe fn take_error(state: *mut lua_State, status: c_int) -> String {
        unsafe {
            let message = lua_tolstring(state, -1, std::ptr::null_mut());
            let message = if message.is_null() {
                format!("Lua error {status} (non-string value)")
            } else {
                CStr::from_ptr(message).to_string_lossy().into_owned()
            };
            lua_settop(state, -2);
            message
        }
    }
}

use ffi::*;

pub(super) struct Lua51Vm<T> {
    state: NonNull<lua_State>,
    thread: Option<NonNull<lua_State>>,
    context: Rc<RefCell<T>>,
}

impl<T> Lua51Vm<T> {
    pub(super) fn create(context: Rc<RefCell<T>>) -> Result<Self> {
        let Some(state) = NonNull::new(unsafe { luaL_newstate() }) else {
            bail!("unable to allocate a Lua 5.1 state");
        };
        unsafe { luaL_openlibs(state.as_ptr()) };
        Ok(Self {
            state,
            thread: None,
            context,
        })
    }

    pub(super) fn load_chunk(&self, source: &[u8], name: &str) -> Result<()> {
        let chunk = CString::new(name)?;
        let state = self.state.as_ptr();
        unsafe {
            let status =
                luaL_loadbuffer(state, source.as_ptr().cast(), source.len(), chunk.as_ptr());
            if status != 0 {
                bail!("compile {name}: {}", take_error(state, status));
            }
            let status = lua_pcall(state, 0, 0, 0);
            if status != 0 {
                bail!("execute {name}: {}", take_error(state, status));
            }
        }
        Ok(())
    }

    pub(super) fn has_function(&self, name: &str) -> bool {
        let Ok(name) = CString::new(name) else {
            return false;
        };
        let state = self.state.as_ptr();
        unsafe {
            get_global(state, name.as_ptr());
            let is_function = lua_type(state, -1) == LUA_TFUNCTION;
            lua_settop(state, -2);
            is_function
        }
    }

    pub(super) fn start_function(&mut self, name: &str) -> Result<()> {
        ensure!(
            self.has_function(name),
            "Lua function '{name}' is not defined"
        );
        let name = CString::new(name)?;
        let state = self.state.as_ptr();
        unsafe {
            // Replace the old thread's GC root; the main stack owns only the active thread.
            lua_settop(state, 0);
            let thread = lua_newthread(state);
            get_global(thread, name.as_ptr());
            self.thread = NonNull::new(thread);
        }
        Ok(())
    }

    pub(super) fn execute(&self) -> Result<f32> {
        let Some(thread) = self.thread else {
            bail!("Lua coroutine has no entry function");
        };
        let thread = thread.as_ptr();
        unsafe {
            match lua_resume(thread, 0) {
                LUA_YIELD => {
                    let delay = lua_tonumber(thread, -1) as f32;
                    lua_settop(thread, 0);
                    Ok(delay)
                }
                0 => {
                    lua_settop(thread, 0);
                    Ok(0.)
                }
                status => bail!("{}", take_error(thread, status)),
            }
        }
    }

    pub(super) fn register(&self, name: &str, function: lua_CFunction) {
        let name = CString::new(name).expect("static Lua function name");
        let state = self.state.as_ptr();
        unsafe {
            self.push_closure(function);
            lua_setfield(state, LUA_GLOBALSINDEX, name.as_ptr());
        }
    }

    pub(super) fn register_namespaced(&self, namespace: &str, name: &str, function: lua_CFunction) {
        let namespace = CString::new(namespace).expect("static Lua namespace");
        let name = CString::new(name).expect("static Lua function name");
        let state = self.state.as_ptr();
        unsafe {
            get_global(state, namespace.as_ptr());
            if lua_type(state, -1) == LUA_TNIL {
                lua_settop(state, -2);
                lua_createtable(state, 0, 0);
                lua_setfield(state, LUA_GLOBALSINDEX, namespace.as_ptr());
                get_global(state, namespace.as_ptr());
            }
            self.push_closure(function);
            lua_setfield(state, -2, name.as_ptr());
            lua_settop(state, -2);
        }
    }

    unsafe fn push_closure(&self, function: lua_CFunction) {
        let state = self.state.as_ptr();
        unsafe {
            lua_pushlightuserdata(state, Rc::as_ptr(&self.context).cast_mut().cast());
            lua_pushcclosure(state, function, 1);
        }
    }
}

impl<T> Drop for Lua51Vm<T> {
    fn drop(&mut self) {
        unsafe { lua_close(self.state.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C-unwind" fn wait(state: *mut lua_State) -> i32 {
        unsafe {
            let context = lua_touserdata(state, CONTEXT_UPVALUE).cast::<RefCell<i32>>();
            *(*context).borrow_mut() += 1;
            lua_yield(state, 1)
        }
    }

    #[test]
    fn runs_native_modulo_and_resumes_a_nested_game_command() {
        let context = Rc::new(RefCell::new(0));
        let mut vm = Lua51Vm::create(context.clone()).unwrap();
        vm.register_namespaced("global", "Wait", wait);
        vm.load_chunk(
            b"assert(_VERSION == 'Lua 5.1' and -4 % 3 == 2)
                  function callback() global.Wait(0.25); global.Wait(0.5) end
                  function main() callback(); error('after wait') end",
            "test script",
        )
        .unwrap();
        vm.start_function("main").unwrap();
        assert_eq!(vm.execute().unwrap(), 0.25);
        assert_eq!(vm.execute().unwrap(), 0.5);
        assert_eq!(*context.borrow(), 2);
        assert!(vm.execute().unwrap_err().to_string().contains("after wait"));
        vm.start_function("callback").unwrap();
        assert_eq!(vm.execute().unwrap(), 0.25);
    }

    #[cfg(any(feature = "swd5", feature = "swdhc", feature = "swdcf"))]
    #[test]
    fn lua_51_and_swd_lua_50_link_and_run_together() {
        let lua50 = shared::scripting::lua50_32::Lua5032Vm::create(Rc::new(RefCell::new(())));
        let lua51 = Lua51Vm::create(Rc::new(RefCell::new(()))).unwrap();
        lua50
            .load_chunk(b"assert(_VERSION == 'Lua 5.0.3')", "SWD Lua")
            .unwrap();
        lua51
            .load_chunk(b"assert(_VERSION == 'Lua 5.1')", "PAL5 Lua")
            .unwrap();
    }
}
