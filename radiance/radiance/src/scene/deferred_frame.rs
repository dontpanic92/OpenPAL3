use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

/// RenderWare frame roots are queued by their first write since camera begin.
/// The queue does not own the roots; releasing an effect can drop one before drain.
#[derive(Default)]
pub(super) struct DeferredFrameQueue {
    pending: RefCell<Vec<Weak<DeferredFrame>>>,
    last_sync: Cell<u64>,
}

pub(super) struct DeferredFrame {
    queue: Weak<DeferredFrameQueue>,
    pending: Cell<bool>,
    last_sync: Cell<Option<u64>>,
    next_branch: Cell<u32>,
}

impl DeferredFrameQueue {
    pub(super) fn track(self: &Rc<Self>) -> Rc<DeferredFrame> {
        Rc::new(DeferredFrame {
            queue: Rc::downgrade(self),
            pending: Cell::new(false),
            last_sync: Cell::new(None),
            next_branch: Cell::new(0),
        })
    }

    pub(super) fn drain(&self) {
        for root in self.pending.borrow_mut().drain(..).rev() {
            if let Some(root) = root.upgrade() {
                root.pending.set(false);
                let serial = self.last_sync.get() + 1;
                self.last_sync.set(serial);
                root.last_sync.set(Some(serial));
            }
        }
    }
}

impl DeferredFrame {
    pub(super) fn replacement(&self) -> Option<Rc<Self>> {
        self.queue.upgrade().map(|queue| queue.track())
    }

    pub(super) fn mark(self: &Rc<Self>) {
        if let Some(queue) = self.queue.upgrade()
            && !self.pending.replace(true)
        {
            queue.pending.borrow_mut().push(Rc::downgrade(self));
        }
    }

    pub(super) fn tracks(&self, queue: &Rc<DeferredFrameQueue>) -> bool {
        Weak::ptr_eq(&self.queue, &Rc::downgrade(queue))
    }

    pub(super) fn alloc_branch(&self) -> u32 {
        let branch = self.next_branch.get();
        self.next_branch.set(branch + 1);
        branch
    }

    pub(super) fn last_sync(&self) -> Option<u64> {
        self.last_sync.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_drains_first_writes_in_reverse_and_coalesces_until_the_next_drain() {
        let queue = Rc::new(DeferredFrameQueue::default());
        let [a, b, c] = std::array::from_fn(|_| queue.track());
        let released = queue.track();
        a.mark();
        b.mark();
        a.mark();
        released.mark();
        c.mark();
        drop(released);
        queue.drain();
        assert_eq!(
            [&a, &b, &c].map(|root| root.last_sync()),
            [Some(3), Some(2), Some(1)]
        );

        c.mark();
        b.mark();
        c.mark();
        queue.drain();
        assert_eq!(
            [&a, &b, &c].map(|root| root.last_sync()),
            [Some(3), Some(4), Some(5)]
        );
    }
}
