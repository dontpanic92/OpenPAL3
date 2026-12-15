//! Shared component-mutation infrastructure for scene containers.
//!
//! `ComponentBag` owns the component map and preserves the existing lifecycle
//! contract used by `CoreEntity` and `CoreScene`: container code decides when
//! lifecycle hooks fire. `load_all` and `drain_loaded_for_unload` are the only
//! helpers here that invoke hooks, and `insert` deliberately does not fire
//! `on_unloading` for a displaced entry so the pre-existing same-UUID overwrite
//! quirk remains intact.

use std::cell::{Cell, RefCell};

use crosscom::ComRc;
use indexmap::IndexMap;
use uuid::Uuid;

use crate::comdef::IComponent;

pub(crate) struct ComponentEntry {
    pub(crate) component: ComRc<IComponent>,
    pub(crate) loaded: bool,
    pub(crate) pending_removal: bool,
}

pub(crate) struct ComponentBag {
    components: RefCell<IndexMap<Uuid, ComponentEntry>>,
}

impl ComponentBag {
    pub(crate) fn new() -> Self {
        Self {
            components: RefCell::new(IndexMap::new()),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.components.borrow().is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.components.borrow().len()
    }

    pub(crate) fn get(&self, uuid: Uuid) -> Option<ComRc<IComponent>> {
        self.components.borrow().get(&uuid).and_then(|entry| {
            if entry.pending_removal {
                None
            } else {
                Some(entry.component.clone())
            }
        })
    }

    pub(crate) fn insert(&self, uuid: Uuid, component: ComRc<IComponent>, loaded: bool) {
        self.components.borrow_mut().insert(
            uuid,
            ComponentEntry {
                component,
                loaded,
                pending_removal: false,
            },
        );
    }

    pub(crate) fn shift_remove(&self, uuid: Uuid) -> Option<ComponentEntry> {
        self.components.borrow_mut().shift_remove(&uuid)
    }

    pub(crate) fn mark_pending_removal(&self, uuid: Uuid) -> Option<(ComRc<IComponent>, bool)> {
        let mut components = self.components.borrow_mut();
        let entry = components.get_mut(&uuid)?;
        if entry.pending_removal {
            return None;
        }

        let was_loaded = entry.loaded;
        entry.loaded = false;
        entry.pending_removal = true;
        Some((entry.component.clone(), was_loaded))
    }

    pub(crate) fn load_all(&self) {
        let uuids: Vec<Uuid> = self.components.borrow().keys().copied().collect();
        for uuid in uuids {
            let component = {
                let mut components = self.components.borrow_mut();
                let entry = match components.get_mut(&uuid) {
                    Some(entry) => entry,
                    None => continue,
                };
                if entry.loaded || entry.pending_removal {
                    continue;
                }
                entry.loaded = true;
                entry.component.clone()
            };
            component.on_loading();
        }
    }

    pub(crate) fn drain_loaded_for_unload(&self) -> Vec<ComRc<IComponent>> {
        self.components
            .borrow_mut()
            .drain(..)
            .filter_map(|(_, entry)| {
                if entry.loaded {
                    Some(entry.component)
                } else {
                    None
                }
            })
            .collect()
    }

    pub(crate) fn dispatch_each<F: FnMut(ComRc<IComponent>)>(&self, mut f: F) {
        let len = self.len();
        for i in 0..len {
            let component = {
                let components = self.components.borrow();
                let (_uuid, entry) = match components.get_index(i) {
                    Some(entry) => entry,
                    None => continue,
                };
                if entry.pending_removal {
                    continue;
                }
                entry.component.clone()
            };
            f(component);
        }
    }
}

pub(crate) struct IterGuard<'a> {
    depth: &'a Cell<u32>,
}

impl<'a> IterGuard<'a> {
    pub(crate) fn new(depth: &'a Cell<u32>) -> Self {
        depth.set(depth.get() + 1);
        Self { depth }
    }
}

impl<'a> Drop for IterGuard<'a> {
    fn drop(&mut self) {
        self.depth.set(self.depth.get() - 1);
    }
}

pub(crate) struct MutationQueue<T> {
    depth: Cell<u32>,
    pending: RefCell<Vec<T>>,
}

impl<T> MutationQueue<T> {
    pub(crate) fn new() -> Self {
        Self {
            depth: Cell::new(0),
            pending: RefCell::new(Vec::new()),
        }
    }

    pub(crate) fn is_iterating(&self) -> bool {
        self.depth.get() > 0
    }

    pub(crate) fn iter_guard(&self) -> IterGuard<'_> {
        IterGuard::new(&self.depth)
    }

    pub(crate) fn enqueue(&self, change: T) {
        self.pending.borrow_mut().push(change);
    }

    pub(crate) fn drain<F: FnMut(T)>(&self, mut apply: F) {
        loop {
            let batch: Vec<T> = self.pending.borrow_mut().drain(..).collect();
            if batch.is_empty() {
                break;
            }

            for change in batch {
                apply(change);
            }
        }
    }
}

#[cfg(test)]
#[path = "mutation_tests.rs"]
mod tests;
