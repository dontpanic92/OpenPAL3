// The C/C++ dependencies are linked against WASI libc on the bare Rust target.
// No preopened directories: the game has only its explicit browser asset mount
// and its IndexedDB-backed save store, not unrestricted filesystem access.
import { WASI, File, OpenFile, ConsoleStdout } from './wasi-shim/index.js';
const wasi = new WASI([], [], [new OpenFile(new File(new Uint8Array())), ConsoleStdout.lineBuffered(console.log), ConsoleStdout.lineBuffered(console.warn)]);
export function attach(exports) { wasi.inst = {exports}; }
export const {
    fd_close, fd_fdstat_get, fd_fdstat_set_flags, fd_prestat_get,
    fd_prestat_dir_name, fd_read, fd_seek, fd_write, path_open,
    poll_oneoff, proc_exit
} = wasi.wasiImport;
