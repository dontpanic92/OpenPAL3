//! Writable game files keep their native paths and bytes. The web host persists
//! snapshots in IndexedDB; assets are mounted separately and remain read-only.
#[cfg(not(wgpu_web))]
pub use std::fs::{create_dir_all, read, read_to_string, remove_file, rename, write};
#[cfg(not(wgpu_web))]
pub use std::process::id as process_id;
#[cfg(not(wgpu_web))]
pub fn exists(path: impl AsRef<std::path::Path>) -> bool { path.as_ref().exists() }

#[cfg(wgpu_web)]
mod web {
    use js_sys::{Array, Object, Reflect, Uint8Array};
    use std::{cell::{Cell, RefCell}, collections::BTreeMap, io, path::{Component, Path}};
    use wasm_bindgen::prelude::*;

    thread_local! {
        static FILES: RefCell<BTreeMap<String, Vec<u8>>> = const { RefCell::new(BTreeMap::new()) };
        static DIRTY: Cell<bool> = const { Cell::new(false) };
    }

    fn key(path: &Path) -> io::Result<String> {
        if !path.starts_with("/save/yaobow") || path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(path.to_str().ok_or(io::ErrorKind::InvalidInput)?.to_owned())
    }
    pub fn process_id() -> u32 { 0 }
    pub fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> { key(path.as_ref()).map(|_| ()) }
    pub fn exists(path: impl AsRef<Path>) -> bool {
        key(path.as_ref()).is_ok_and(|k| FILES.with(|f| f.borrow().contains_key(&k)))
    }
    pub fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        let k=key(path.as_ref()).map_err(|_| io::ErrorKind::NotFound)?;
        FILES.with(|f| f.borrow().get(&k).cloned().ok_or(io::ErrorKind::NotFound.into()))
    }
    pub fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
        String::from_utf8(read(path)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData,e))
    }
    pub fn write(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> io::Result<()> {
        let k=key(path.as_ref())?;
        FILES.with(|f| f.borrow_mut().insert(k,bytes.as_ref().to_vec()));
        DIRTY.set(true); Ok(())
    }
    pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        let from=key(from.as_ref())?; let to=key(to.as_ref())?;
        FILES.with(|f| {
            let mut f=f.borrow_mut(); let data=f.remove(&from).ok_or(io::ErrorKind::NotFound)?;
            f.insert(to,data); Ok::<_,io::Error>(())
        })?;
        DIRTY.set(true); Ok(())
    }
    pub fn remove_file(path: impl AsRef<Path>) -> io::Result<()> {
        let k=key(path.as_ref())?;
        FILES.with(|f| f.borrow_mut().remove(&k)).ok_or(io::ErrorKind::NotFound)?;
        DIRTY.set(true); Ok(())
    }
    pub fn restore(files: &Array) -> Result<(),JsValue> {
        let mut restored=BTreeMap::new();
        for entry in files.iter() {
            let name=Reflect::get(&entry,&"path".into())?.as_string().ok_or("Missing save path")?;
            let name=key(Path::new(&name)).map_err(|e| JsValue::from_str(&e.to_string()))?;
            let data=Reflect::get(&entry,&"data".into())?.dyn_into::<Uint8Array>()?;
            if restored.insert(name,data.to_vec()).is_some() { return Err("Duplicate save file".into()); }
        }
        FILES.with(|f| *f.borrow_mut()=restored);
        DIRTY.set(false); Ok(())
    }
    pub fn snapshot(force: bool) -> Option<Array> {
        if !force && !DIRTY.get() { return None }
        DIRTY.set(false);
        let files=Array::new();
        FILES.with(|f| for (path,data) in f.borrow().iter() {
            let entry=Object::new();
            Reflect::set(&entry,&"path".into(),&path.as_str().into()).unwrap();
            Reflect::set(&entry,&"data".into(),&Uint8Array::from(data.as_slice())).unwrap();
            files.push(&entry);
        });
        Some(files)
    }
}
#[cfg(wgpu_web)]
pub use web::*;
