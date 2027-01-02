//! Category-based resource browser. Walks the editor's `MiniFs` once
//! and buckets every file by extension, then serves filtered queries
//! to the resources panel.
//!
//! The index is built lazily and invalidated when the project overlay changes.

use std::cell::RefCell;
use std::rc::Rc;

use crosscom::ComRc;
use editor_core::assets::{AssetIndex, AssetKind, BrowseProfile};
use mini_fs::MiniFs;

use crate::comdef::editor_services::{IResourceManager, IResourceManagerImpl};

pub struct ResourceManager {
    vfs: Rc<MiniFs>,
    buckets: RefCell<Option<Vec<Vec<String>>>>,
    last_string: RefCell<String>,
}

ComObject_ResourceManager!(super::ResourceManager);

impl ResourceManager {
    pub fn create(vfs: Rc<MiniFs>) -> ComRc<IResourceManager> {
        ComRc::from_object(Self {
            vfs,
            buckets: RefCell::new(None),
            last_string: RefCell::new(String::new()),
        })
    }

    fn ensure_built(&self) {
        if self.buckets.borrow().is_some() {
            return;
        }
        let mut warnings = Vec::new();
        let index = AssetIndex::read(&self.vfs, BrowseProfile::Categories, &mut warnings);
        for warning in warnings {
            log::warn!("{warning}");
        }
        let index = match index {
            Ok(index) => index,
            Err(error) => {
                log::error!("Could not index resources: {error:#}");
                return;
            }
        };
        let mut buckets = vec![Vec::new(); AssetKind::ALL.len()];
        for asset in index.assets {
            buckets[asset.kind as usize].push(asset.path);
        }
        for b in &mut buckets {
            b.sort();
        }
        *self.buckets.borrow_mut() = Some(buckets);
    }

    fn set_last(&self, s: String) -> &str {
        let s = if s.contains('\0') {
            s.replace('\0', "")
        } else {
            s
        };
        *self.last_string.borrow_mut() = s;
        // SAFETY: see ConfigService::get_asset_path — single-threaded
        // script/UI path; codegen copies the &str into a CString
        // immediately on return.
        unsafe { (*self.last_string.as_ptr()).as_str() }
    }
}

impl ResourceManager {
    /// Drops the cached category index. The next `category_*` call
    /// rescans the VFS, picking up any paths a project overlay just
    /// added/changed (see `services::project_overlay`).
    pub fn invalidate(&self) {
        *self.buckets.borrow_mut() = None;
    }
}

impl IResourceManagerImpl for ResourceManager {
    fn invalidate(&self) {
        ResourceManager::invalidate(self);
    }

    fn category_count(&self) -> i32 {
        AssetKind::ALL.len() as i32
    }

    fn category_name(&self, idx: i32) -> &str {
        AssetKind::ALL
            .get(idx as usize)
            .map_or("", |kind| kind.label())
    }

    fn category_entry_count(&self, idx: i32, filter: &str) -> i32 {
        self.ensure_built();
        let buckets = self.buckets.borrow();
        let Some(buckets) = buckets.as_ref() else {
            return 0;
        };
        let Some(bucket) = buckets.get(idx as usize) else {
            return 0;
        };
        count_matches(bucket, filter) as i32
    }

    fn category_entry_path(&self, idx: i32, filter: &str, row: i32) -> &str {
        self.ensure_built();
        let path = {
            let buckets = self.buckets.borrow();
            let Some(buckets) = buckets.as_ref() else {
                return self.set_last(String::new());
            };
            let Some(bucket) = buckets.get(idx as usize) else {
                return self.set_last(String::new());
            };
            nth_match(bucket, filter, row.max(0) as usize).unwrap_or_default()
        };
        self.set_last(path)
    }
}

fn matches(path: &str, filter_lower: &str) -> bool {
    filter_lower.is_empty() || path.to_lowercase().contains(filter_lower)
}

fn count_matches(bucket: &[String], filter: &str) -> usize {
    let f = filter.to_lowercase();
    bucket.iter().filter(|p| matches(p, &f)).count()
}

fn nth_match(bucket: &[String], filter: &str, row: usize) -> Option<String> {
    let f = filter.to_lowercase();
    bucket.iter().filter(|p| matches(p, &f)).nth(row).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn category_index_emits_clean_paths_for_nested_localfs() {
        // Regression: walking a MiniFs(LocalFs) tree previously
        // produced doubled prefixes like
        // "/scene/Q01/scene/Q01/Q01.scn" because entry names from
        // LocalFs are relative to the store root, not the queried
        // directory. The browser ended up listing paths the rest
        // of the editor could not open.
        let root =
            std::env::temp_dir().join(format!("yaobow_editor_rm_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("scene/Q01")).unwrap();
        fs::write(root.join("scene/Q01/Q01.scn"), b"").unwrap();
        fs::write(root.join("root.txt"), b"").unwrap();

        let vfs = Rc::new(mini_fs::MiniFs::new(false).mount("/", mini_fs::LocalFs::new(&root)));
        let rm = ResourceManager::create(vfs);

        let scenes_idx = AssetKind::Scene as i32;
        assert_eq!(rm.category_entry_count(scenes_idx, ""), 1);
        assert_eq!(
            rm.category_entry_path(scenes_idx, "", 0).to_string(),
            "/scene/Q01/Q01.scn"
        );

        let data_idx = AssetKind::Data as i32;
        assert_eq!(
            rm.category_entry_path(data_idx, "", 0).to_string(),
            "/root.txt"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
