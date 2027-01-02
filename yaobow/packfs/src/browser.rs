//! Bare-wasm browser file store. Selected local Files remain in the worker;
//! a read or seek only synchronously reads the requested Blob range.
use js_sys::{Array, Reflect, Uint8Array};
use mini_fs::{Entries, Entry, EntryKind, MiniFs, Store};
use std::{cell::RefCell, collections::BTreeMap, ffi::OsString, io::{self, Read, Seek, SeekFrom}, path::{Path, PathBuf}, rc::Rc};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = "
let files = [];
export function mount_local_files(input) { files = input.map(x => x.data); }
export function read_local_range(index, position, count) {
    const file = files[index];
    if (!(file instanceof Blob)) throw new Error('Local file handle unavailable');
    return new Uint8Array(new FileReaderSync().readAsArrayBuffer(file.slice(position, position + count)));
}
")]
extern "C" {
    fn mount_local_files(files: &Array);
    #[wasm_bindgen(catch)]
    fn read_local_range(index: u32, position: f64, count: u32) -> Result<Uint8Array, JsValue>;
}

#[derive(Clone, Debug)]
struct FileMeta { name: String, index: u32, size: u64 }
#[derive(Clone, Default)]
struct BrowserFs { files: Rc<BTreeMap<String, FileMeta>> }
thread_local! { static LOCAL: RefCell<BrowserFs> = RefCell::new(BrowserFs::default()); }

fn key(path: &Path) -> io::Result<String> {
    let name = path.to_str().ok_or(io::ErrorKind::InvalidInput)?.replace('\\', "/");
    if name.split('/').any(|part| part == "..") { return Err(io::ErrorKind::PermissionDenied.into()); }
    Ok(name.trim_start_matches('/').trim_start_matches("./").trim_end_matches('/').to_lowercase())
}

/// The launcher passes the selected directory as `{name: relative path, data: File}`.
/// Reject malformed names/handles before installing the new mount.
pub fn mount_assets(files: &Array) -> Result<(), JsValue> {
    let mut entries = BTreeMap::new();
    for index in 0..files.length() {
        let file=files.get(index);
        let name=Reflect::get(&file, &JsValue::from_str("name"))?.as_string().ok_or(JsValue::from_str("Missing local path"))?;
        let data=Reflect::get(&file, &JsValue::from_str("data"))?;
        let size=Reflect::get(&data, &JsValue::from_str("size"))?.as_f64().filter(|v| v.is_finite() && *v >= 0. && *v <= 9_007_199_254_740_991.).ok_or(JsValue::from_str("Invalid local file size"))? as u64;
        let normalized=key(Path::new(&name)).map_err(|e| JsValue::from_str(&e.to_string()))?;
        if normalized.is_empty() || entries.contains_key(&normalized) { return Err(JsValue::from_str("Empty or duplicate local path")); }
        entries.insert(normalized, FileMeta { name, index, size });
    }
    mount_local_files(files);
    LOCAL.with(|local| *local.borrow_mut()=BrowserFs { files: Rc::new(entries) });
    Ok(())
}

pub struct BrowserFile { index: u32, size: u64, cursor: u64 }
impl Read for BrowserFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count=(buf.len() as u64).min(self.size.saturating_sub(self.cursor)).min(u32::MAX as u64) as usize;
        if count==0 {return Ok(0)}
        let bytes=read_local_range(self.index,self.cursor as f64,count as u32).map_err(|_| io::Error::other("Local Blob read failed"))?;
        let read=bytes.length() as usize;
        if read>count {return Err(io::ErrorKind::InvalidData.into())}
        bytes.copy_to(&mut buf[..read]);self.cursor+=read as u64;Ok(read)
    }
}
impl Seek for BrowserFile {
    fn seek(&mut self, pos: SeekFrom)->io::Result<u64> {
        let next=match pos {SeekFrom::Start(v)=>Some(v),SeekFrom::Current(v)=>self.cursor.checked_add_signed(v),SeekFrom::End(v)=>self.size.checked_add_signed(v)}.ok_or(io::ErrorKind::InvalidInput)?;
        self.cursor=next;Ok(next)
    }
}
// Holds only integer index/length/cursor, no JS handle.
impl mini_fs::UserFile for BrowserFile {}

impl Store for BrowserFs {
    type File=BrowserFile;
    fn open_path(&self,path:&Path)->io::Result<Self::File> {
        let meta=self.files.get(&key(path)?).ok_or(io::ErrorKind::NotFound)?;
        Ok(BrowserFile {index:meta.index,size:meta.size,cursor:0})
    }
    fn entries_path(&self,path:&Path)->io::Result<Entries<'_>> {
        let prefix=key(path)?;
        let prefix=if prefix.is_empty() {prefix} else {format!("{prefix}/")};
        let mut children=BTreeMap::new();
        for (name,meta) in self.files.range(prefix.clone()..) {
            let Some(relative)=name.strip_prefix(&prefix) else {break};
            let child=relative.split('/').next().unwrap_or("");
            if child.is_empty() {continue}
            let original=meta.name.get(prefix.len()..).and_then(|n|n.split('/').next()).unwrap_or(child);
            let kind=if relative.contains('/') {EntryKind::Dir} else {EntryKind::File};
            children.insert(child.to_owned(),Entry{name:OsString::from(original),kind});
        }
        if children.is_empty() && !prefix.is_empty() {return Err(io::ErrorKind::NotFound.into())}
        Ok(Entries::new(children.into_values().map(Ok)))
    }
}

pub fn open(path:&Path)->io::Result<BrowserFile>{LOCAL.with(|local|local.borrow().open_path(path))}

/// Mount original PAL3 CPK files over the browser's local-file Store exactly
/// as the native packfs mounts each archive over LocalFs.
pub fn init_virtual_fs<P:AsRef<Path>>(_local_asset_path:P,_pkg_key:Option<&str>)->MiniFs {
    let local=LOCAL.with(|v|v.borrow().clone());
    let mut vfs=MiniFs::new(false).mount("/",local.clone());
    for meta in local.files.values() {
        let path=PathBuf::from(&meta.name);
        if path.components().any(|c|c.as_os_str().eq_ignore_ascii_case("PALSound")){continue}
        if path.extension().is_some_and(|e|e.eq_ignore_ascii_case("cpk")) {
            let mount=Path::new("/").join(path.with_extension(""));
            match crate::cpk::CpkFs::new(&path){Ok(cpk)=>vfs=vfs.mount(mount,cpk),Err(err)=>log::warn!("Skipping unreadable local CPK {:?}: {err}",path)}
        }
    }
    vfs
}
