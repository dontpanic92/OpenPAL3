#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ActorTaskMode {
    AppendZero = 0,
    Append = 1,
    Replace = 2,
    Interrupt = 3,
    /// Code4 is idle-only in 0x50b070, but appends in owner-bound 0x50ad30.
    IdleOnly = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActorTaskId(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorTaskError {
    StaleOwner,
    Full,
    IdExhausted,
    UnknownTask,
    Busy,
    InvalidMode,
}

#[derive(Default)]
pub struct ActorTaskCallback {
    pub finished: bool,
    pub promote_front: bool,
    pub promote_dispatched: bool,
}

pub struct ActorTaskEvent<T> {
    pub dispatched: Option<ActorTaskId>,
    pub completed: Option<T>,
    pub abandoned: Vec<T>,
}

pub struct ActorTask<T> {
    pub id: ActorTaskId,
    pub mode: ActorTaskMode,
    pub initialized: bool,
    pub finished: bool,
    pub payload: T,
}

/// Battle-local native 0x50ad30 task storage, not an animation player.
/// Interrupt preserves displaced payloads but clears the previous front's
/// initialization flag; resumption is callback reinitialization, not seeking
/// an old animation to a saved frame. No pending task is serialized.
pub struct ActorTaskQueue<T> {
    owner: Option<(u64, bool)>,
    tasks: Vec<ActorTask<T>>,
    next_id: u64,
}

impl<T> Default for ActorTaskQueue<T> {
    fn default() -> Self {
        Self {
            owner: None,
            tasks: Vec::new(),
            next_id: 0,
        }
    }
}

impl<T> ActorTaskQueue<T> {
    pub fn owner(&self) -> Option<(u64, bool)> {
        self.owner
    }

    pub fn tasks(&self) -> &[ActorTask<T>] {
        &self.tasks
    }

    pub(super) fn tasks_mut(&mut self) -> &mut [ActorTask<T>] {
        &mut self.tasks
    }

    /// Native 0x50a6f0 tests the allocated count, including finished tasks
    /// which have not reached the separate cleanup scan.
    pub fn is_idle(&self) -> bool {
        self.tasks.is_empty()
    }

    pub fn acquire(&mut self, owner: u64, protected: bool) -> bool {
        if self.owner.is_some() {
            return false;
        }
        self.owner = Some((owner, protected));
        true
    }

    /// Native 0x4fe550 waits for protected ownership, even for the same ID.
    /// Unprotected ownership is cleared before the new protected acquisition.
    pub fn acquire_group(&mut self, owner: u64) -> bool {
        if self.owner.is_some_and(|(_, protected)| protected) {
            return false;
        }
        if self.owner.is_some() {
            self.tasks.clear();
        }
        self.owner = Some((owner, true));
        true
    }

    /// Original ordinary release is unconditional. Validate the owner here
    /// so an obsolete group cannot clear a newer group's tasks.
    pub fn release(&mut self, owner: u64) -> Result<(), ActorTaskError> {
        self.check_owner(owner)?;
        self.tasks.clear();
        self.owner = None;
        Ok(())
    }

    pub fn clear(&mut self, owner: u64) -> Result<(), ActorTaskError> {
        self.check_owner(owner)?;
        self.tasks.clear();
        Ok(())
    }

    pub fn push(
        &mut self,
        owner: u64,
        mode: ActorTaskMode,
        payload: T,
    ) -> Result<ActorTaskId, ActorTaskError> {
        self.check_owner(owner)?;
        self.insert(mode, payload)
    }

    /// Native 0x50b070 inserts without taking or releasing the actor's group
    /// owner. Codes2/3 replace/interrupt; code4 requires an allocated count0,
    /// including when the previous task has finished but is not cleaned up.
    pub fn inject(
        &mut self,
        mode: ActorTaskMode,
        payload: T,
    ) -> Result<ActorTaskId, ActorTaskError> {
        if matches!(mode, ActorTaskMode::AppendZero | ActorTaskMode::Append) {
            return Err(ActorTaskError::InvalidMode);
        }
        if mode == ActorTaskMode::IdleOnly && !self.is_idle() {
            return Err(ActorTaskError::Busy);
        }
        self.insert(mode, payload)
    }

    fn insert(&mut self, mode: ActorTaskMode, payload: T) -> Result<ActorTaskId, ActorTaskError> {
        // The original has 64 slots but no insertion bound check.
        if mode != ActorTaskMode::Replace && self.tasks.len() >= 64 {
            return Err(ActorTaskError::Full);
        }
        let next = self
            .next_id
            .checked_add(1)
            .ok_or(ActorTaskError::IdExhausted)?;
        let id = ActorTaskId(next);
        let task = ActorTask {
            id,
            mode,
            initialized: false,
            finished: false,
            payload,
        };
        match mode {
            ActorTaskMode::AppendZero | ActorTaskMode::Append | ActorTaskMode::IdleOnly => {
                self.tasks.push(task);
            }
            ActorTaskMode::Replace => {
                self.tasks.clear();
                self.tasks.push(task);
            }
            ActorTaskMode::Interrupt => {
                if let Some(previous) = self.tasks.first_mut() {
                    previous.initialized = false;
                }
                self.tasks.insert(0, task);
            }
        }
        self.next_id = next;
        Ok(id)
    }

    /// Native 0x50b430 dispatches only the first unfinished task. The callback
    /// owns its initialization flag; successful completion awaits cleanup.
    pub fn dispatch<E>(
        &mut self,
        callback: impl FnOnce(&mut T, &mut bool) -> Result<bool, E>,
    ) -> Result<Option<ActorTaskId>, E> {
        let Some(task) = self.tasks.iter_mut().find(|task| !task.finished) else {
            return Ok(None);
        };
        task.finished = callback(&mut task.payload, &mut task.initialized)?;
        Ok(Some(task.id))
    }

    /// Native 0x50a180 dispatches, removes one finished task, then scans
    /// suspended mode3 tasks. 0x50e550 promotes the front (not necessarily the
    /// dispatched entry) after an attack marker, so a hit reaction can abandon
    /// that already-hit attack instead of restarting it and duplicating hits.
    pub fn dispatch_event<E>(
        &mut self,
        callback: impl FnOnce(&mut T, &mut bool) -> Result<ActorTaskCallback, E>,
    ) -> Result<ActorTaskEvent<T>, E> {
        let dispatched = if let Some(task) = self.tasks.iter_mut().find(|task| !task.finished) {
            let id = task.id;
            let outcome = callback(&mut task.payload, &mut task.initialized)?;
            task.finished = outcome.finished;
            if outcome.promote_dispatched {
                task.mode = ActorTaskMode::Interrupt;
            }
            if outcome.promote_front {
                self.tasks[0].mode = ActorTaskMode::Interrupt;
            }
            Some(id)
        } else {
            None
        };
        Ok(ActorTaskEvent {
            dispatched,
            completed: self.cleanup_finished(),
            abandoned: self.cleanup_suspended_interrupts(),
        })
    }

    pub fn finish(&mut self, id: ActorTaskId) -> Result<(), ActorTaskError> {
        self.tasks
            .iter_mut()
            .find(|task| task.id == id)
            .ok_or(ActorTaskError::UnknownTask)?
            .finished = true;
        Ok(())
    }

    /// Native 0x50b4c0 removes at most one finished task per scan.
    pub fn cleanup_finished(&mut self) -> Option<T> {
        let index = self.tasks.iter().position(|task| task.finished)?;
        Some(self.tasks.remove(index).payload)
    }

    /// Native 0x50b4f0 scans suspended entries starting at index1. Removing
    /// an entry still advances the index, so adjacent interrupts can survive
    /// one scan. Preserve that behavior instead of filtering them all at once.
    pub fn cleanup_suspended_interrupts(&mut self) -> Vec<T> {
        let mut removed = Vec::new();
        let mut index = 1;
        while index < self.tasks.len() {
            if self.tasks[index].mode == ActorTaskMode::Interrupt {
                removed.push(self.tasks.remove(index).payload);
            }
            index += 1;
        }
        removed
    }

    fn check_owner(&self, owner: u64) -> Result<(), ActorTaskError> {
        if self.owner.is_some_and(|(current, _)| current == owner) {
            Ok(())
        } else {
            Err(ActorTaskError::StaleOwner)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interruption_preserves_payloads_reinitializes_and_never_chains_dispatch() {
        let mut queue = ActorTaskQueue::default();
        assert!(queue.acquire(7, true));
        let first = queue.push(7, ActorTaskMode::Append, vec![10]).unwrap();
        queue
            .dispatch(|payload, initialized| {
                payload.push(20);
                *initialized = true;
                Ok::<_, ()>(false)
            })
            .unwrap();
        let interrupt = queue.push(7, ActorTaskMode::Interrupt, vec![30]).unwrap();
        assert_eq!(queue.tasks()[1].payload, [10, 20]);
        assert!(!queue.tasks()[1].initialized);
        let mut calls = 0;
        assert_eq!(
            queue
                .dispatch(|_, initialized| {
                    calls += 1;
                    assert!(!*initialized);
                    *initialized = true;
                    Ok::<_, ()>(true)
                })
                .unwrap(),
            Some(interrupt)
        );
        assert_eq!(calls, 1);
        assert!(!queue.is_idle());
        assert_eq!(queue.cleanup_finished(), Some(vec![30]));
        assert_eq!(
            queue
                .dispatch(|payload, initialized| {
                    assert_eq!(payload, &[10, 20]);
                    assert!(!*initialized);
                    *initialized = true;
                    Ok::<_, ()>(true)
                })
                .unwrap(),
            Some(first)
        );
        assert!(!queue.is_idle());
        assert_eq!(queue.cleanup_finished(), Some(vec![10, 20]));
        assert!(queue.is_idle());
        assert_eq!(queue.finish(interrupt), Err(ActorTaskError::UnknownTask));
    }

    #[test]
    fn protected_ownership_capacity_and_callback_errors_preserve_pending_tasks() {
        let mut queue = ActorTaskQueue::default();
        assert!(queue.acquire(7, false));
        let old = queue.push(7, ActorTaskMode::Append, 1).unwrap();
        assert!(queue.acquire_group(8));
        assert!(queue.is_idle());
        assert!(!queue.acquire_group(8));
        assert!(!queue.acquire_group(9));
        assert_eq!(queue.release(7), Err(ActorTaskError::StaleOwner));
        assert_eq!(queue.finish(old), Err(ActorTaskError::UnknownTask));
        for value in 0..64 {
            queue.push(8, ActorTaskMode::Append, value).unwrap();
        }
        assert_eq!(
            queue.push(8, ActorTaskMode::Interrupt, 65),
            Err(ActorTaskError::Full)
        );
        assert_eq!(
            queue.inject(ActorTaskMode::Interrupt, 65),
            Err(ActorTaskError::Full)
        );
        assert_eq!(
            queue.push(9, ActorTaskMode::Replace, 66),
            Err(ActorTaskError::StaleOwner)
        );
        assert_eq!(
            queue.dispatch(|_, _| Err::<bool, _>("blocked")),
            Err("blocked")
        );
        queue.finish(queue.tasks()[1].id).unwrap();
        assert_eq!(
            queue
                .dispatch_event(|_, _| Err::<ActorTaskCallback, _>("blocked"))
                .err(),
            Some("blocked")
        );
        assert!(!queue.tasks()[0].finished);
        assert!(queue.tasks()[1].finished);
        assert_eq!(queue.tasks().len(), 64);
        let id = queue.inject(ActorTaskMode::Replace, 67).unwrap();
        assert_eq!(queue.owner(), Some((8, true)));
        queue.next_id = u64::MAX;
        assert_eq!(
            queue.push(8, ActorTaskMode::Replace, 68),
            Err(ActorTaskError::IdExhausted)
        );
        assert_eq!(queue.tasks()[0].id, id);
        assert_eq!(queue.tasks()[0].payload, 67);
        queue.release(8).unwrap();
        assert!(queue.is_idle());
    }

    #[test]
    fn dispatched_promotion_does_not_promote_a_finished_front() {
        let mut queue = ActorTaskQueue::default();
        assert!(queue.acquire(7, true));
        for value in [10, 20] {
            let id = queue.push(7, ActorTaskMode::Append, value).unwrap();
            queue.finish(id).unwrap();
        }
        let cast = queue.push(7, ActorTaskMode::Append, 30).unwrap();
        let event = queue
            .dispatch_event(|_, initialized| {
                *initialized = true;
                Ok::<_, ()>(ActorTaskCallback {
                    promote_dispatched: true,
                    ..Default::default()
                })
            })
            .unwrap();
        assert_eq!(event.dispatched, Some(cast));
        assert_eq!(event.completed, Some(10));
        assert_eq!(event.abandoned, [30]);
        assert_eq!(queue.tasks()[0].payload, 20);
        assert_eq!(queue.tasks()[0].mode, ActorTaskMode::Append);
    }

    #[test]
    fn reaction_injection_resumes_unhit_tasks_but_abandons_promoted_attacks() {
        for already_hit in [false, true] {
            let mut queue = ActorTaskQueue::default();
            assert!(queue.acquire(7, true));
            let attack = queue.push(7, ActorTaskMode::Append, vec![10, 20]).unwrap();
            queue
                .dispatch_event(|_, initialized| {
                    *initialized = true;
                    Ok::<_, ()>(ActorTaskCallback {
                        promote_front: already_hit,
                        ..Default::default()
                    })
                })
                .unwrap();
            let reaction = queue.inject(ActorTaskMode::Interrupt, vec![30]).unwrap();
            assert_eq!(queue.owner(), Some((7, true)));
            assert_eq!(queue.tasks()[1].payload, [10, 20]);
            assert!(!queue.tasks()[1].initialized);
            let step = queue
                .dispatch_event(|_, initialized| {
                    *initialized = true;
                    Ok::<_, ()>(ActorTaskCallback::default())
                })
                .unwrap();
            assert_eq!(step.dispatched, Some(reaction));
            assert_eq!(
                step.abandoned,
                if already_hit {
                    vec![vec![10, 20]]
                } else {
                    vec![]
                }
            );
            assert!(step.completed.is_none());
            let step = queue
                .dispatch_event(|_, _| {
                    Ok::<_, ()>(ActorTaskCallback {
                        finished: true,
                        ..Default::default()
                    })
                })
                .unwrap();
            assert_eq!(step.completed, Some(vec![30]));
            if already_hit {
                let step = queue
                    .dispatch_event(|_, _| -> Result<ActorTaskCallback, ()> {
                        panic!("An already-hit attack must not be replayed")
                    })
                    .unwrap();
                assert!(step.dispatched.is_none());
                assert!(queue.is_idle());
            } else {
                assert_eq!(queue.tasks()[0].id, attack);
                assert!(!queue.tasks()[0].initialized);
                let step = queue
                    .dispatch_event(|payload, initialized| {
                        assert!(!*initialized);
                        assert_eq!(payload, &[10, 20]);
                        *initialized = true;
                        Ok::<_, ()>(ActorTaskCallback {
                            finished: true,
                            ..Default::default()
                        })
                    })
                    .unwrap();
                assert_eq!(step.dispatched, Some(attack));
                assert_eq!(step.completed, Some(vec![10, 20]));
            }
            assert_eq!(queue.owner(), Some((7, true)));
            queue.release(7).unwrap();
        }
    }

    #[test]
    fn idle_only_injection_preserves_unowned_tasks_at_group_acquisition() {
        let mut queue = ActorTaskQueue::default();
        let reaction = queue.inject(ActorTaskMode::IdleOnly, 1).unwrap();
        assert_eq!(queue.owner(), None);
        assert!(queue.acquire_group(7));
        assert_eq!(queue.tasks()[0].id, reaction);
        queue.finish(reaction).unwrap();
        assert_eq!(
            queue.inject(ActorTaskMode::IdleOnly, 2),
            Err(ActorTaskError::Busy)
        );
        assert_eq!(
            queue.inject(ActorTaskMode::Append, 2),
            Err(ActorTaskError::InvalidMode)
        );
        assert_eq!(queue.release(8), Err(ActorTaskError::StaleOwner));
        let step = queue
            .dispatch_event(|_, _| -> Result<ActorTaskCallback, ()> {
                panic!("Finished tasks must not dispatch")
            })
            .unwrap();
        assert!(step.dispatched.is_none());
        assert_eq!(step.completed, Some(1));
        assert!(queue.is_idle());
        queue.inject(ActorTaskMode::IdleOnly, 2).unwrap();
        assert_eq!(queue.owner(), Some((7, true)));
    }

    #[test]
    #[ignore = "requires PAL3_ACTOR_TASK_ORACLE from the original executable"]
    fn actor_task_queue_matches_original_insertion_dispatch_and_cleanup() {
        compare_queue_oracle("PAL3_ACTOR_TASK_ORACLE");
    }

    #[test]
    #[ignore = "requires PAL3_ACTOR_INJECTION_ORACLE from the original executable"]
    fn actor_injection_and_event_retirement_match_original_callbacks() {
        compare_queue_oracle("PAL3_ACTOR_INJECTION_ORACLE");
    }

    fn compare_queue_oracle(variable: &str) {
        let oracle: serde_json::Value =
            serde_json::from_slice(&std::fs::read(std::env::var(variable).unwrap()).unwrap())
                .unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let mut queue = ActorTaskQueue::default();
            for frame in case.as_array().unwrap() {
                let action = &frame["action"];
                let owner = action[1].as_u64().unwrap_or(0);
                let result = match action[0].as_str().unwrap() {
                    "acquire" => queue.acquire(owner, action[2].as_bool().unwrap()),
                    "group" => queue.acquire_group(owner),
                    "release" => queue.release(owner).is_ok(),
                    "clear" => queue.clear(owner).is_ok(),
                    "push" | "inject" => {
                        let owned = action[0] == "push";
                        let offset = usize::from(owned);
                        let mode = match action[1 + offset].as_u64().unwrap() {
                            0 => ActorTaskMode::AppendZero,
                            1 => ActorTaskMode::Append,
                            2 => ActorTaskMode::Replace,
                            3 => ActorTaskMode::Interrupt,
                            4 => ActorTaskMode::IdleOnly,
                            _ => unreachable!(),
                        };
                        let payload = action[2 + offset].clone();
                        if owned {
                            queue.push(owner, mode, payload).is_ok()
                        } else {
                            queue.inject(mode, payload).is_ok()
                        }
                    }
                    "dispatch" => {
                        let mut events = Vec::new();
                        queue
                            .dispatch(|payload, initialized| {
                                events.push(serde_json::json!([payload, *initialized]));
                                *initialized = true;
                                Ok::<_, ()>(action[1].as_bool().unwrap())
                            })
                            .unwrap();
                        assert_eq!(serde_json::json!(events), frame["events"]);
                        true
                    }
                    "event" => {
                        let mut events = Vec::new();
                        let step = queue
                            .dispatch_event(|payload, initialized| {
                                events.push(serde_json::json!([payload, *initialized]));
                                let outcome = &frame["callback_outcome"];
                                *initialized = outcome["initialized"].as_bool().unwrap();
                                Ok::<_, ()>(ActorTaskCallback {
                                    finished: outcome["finished"].as_bool().unwrap(),
                                    promote_front: outcome["promote_front"].as_bool().unwrap(),
                                    ..Default::default()
                                })
                            })
                            .unwrap();
                        assert_eq!(serde_json::json!(events), frame["events"], "{frame}");
                        assert_eq!(
                            serde_json::json!(step.dispatched.map(|id| id.0)),
                            frame["dispatched"],
                            "{frame}",
                        );
                        assert_eq!(
                            serde_json::json!(step.completed),
                            frame["completed"],
                            "{frame}"
                        );
                        assert_eq!(
                            serde_json::json!(step.abandoned),
                            frame["abandoned"],
                            "{frame}"
                        );
                        true
                    }
                    "cleanup" => {
                        queue.cleanup_finished();
                        true
                    }
                    "suspended" => {
                        queue.cleanup_suspended_interrupts();
                        true
                    }
                    _ => unreachable!(),
                };
                assert_eq!(result, frame["result"].as_bool().unwrap(), "{frame}");
                let tasks: Vec<_> = queue.tasks().iter().map(|task| serde_json::json!({
                    "id": task.id.0, "mode": task.mode as u8,
                    "initialized": task.initialized, "finished": task.finished, "payload": task.payload,
                })).collect();
                assert_eq!(serde_json::json!(tasks), frame["tasks"], "{frame}");
                let owner = queue
                    .owner()
                    .map(|(id, protected)| serde_json::json!([id, protected]));
                assert_eq!(serde_json::json!(owner), frame["owner"], "{frame}");
                assert_eq!(queue.is_idle(), frame["idle"].as_bool().unwrap(), "{frame}");
            }
        }
    }
}
