/// The native root owns both the shared generation counter and overload modal.
pub trait GroupRoot {
    fn generation(&mut self) -> &mut u32;
    fn overload(&mut self);
}

pub(super) fn next_generation(counter: &mut u32) -> u32 {
    *counter = counter.wrapping_add(1);
    if *counter >= 0x7fffffff {
        *counter = 1;
    }
    *counter
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GroupId {
    pub slot: usize,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupState {
    Queued = 2,
    Running = 3,
    Finished = 4,
}

#[derive(Clone, Copy, Debug)]
pub enum GroupCallback<C> {
    Function(C),
    /// Native 4fe600 releases actor ownership; the dispatcher must perform that release.
    ActorReturn(C),
}

impl<C: Copy> GroupCallback<C> {
    pub fn payload(self) -> C {
        match self {
            Self::Function(payload) | Self::ActorReturn(payload) => payload,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GroupInvocation<C> {
    pub group: GroupId,
    pub callback: usize,
    pub generation: u32,
    pub kind: GroupCallback<C>,
    pub start: f32,
    pub duration: f32,
    pub cancelled: bool,
}

struct Callback<C> {
    kind: GroupCallback<C>,
    generation: u32,
    state: GroupState,
    start: f32,
    delay: f32,
    duration: f32,
    result: i32,
    cancelled: bool,
}

struct Group<C> {
    id: GroupId,
    kind: i32,
    state: GroupState,
    result: i32,
    auto_release: bool,
    callbacks: Vec<Callback<C>>,
}

impl<C: Copy> Group<C> {
    fn callback_at(&mut self, index: usize, now: f32) -> Option<GroupInvocation<C>> {
        if index > 0 {
            let previous = self.callbacks.get(index - 1)?;
            let current = self.callbacks.get(index)?;
            if current.state == GroupState::Queued {
                let ready = if current.delay < 0. {
                    previous.state == GroupState::Finished
                } else {
                    previous.state != GroupState::Queued
                        && f64::from(now) - f64::from(previous.start) > f64::from(current.delay)
                };
                if ready {
                    self.callbacks[index].state = GroupState::Running;
                    self.callbacks[index].start = now;
                }
            }
        }
        let callback = self.callbacks.get(index)?;
        (callback.state == GroupState::Running).then_some(GroupInvocation {
            group: self.id,
            callback: index,
            generation: callback.generation,
            kind: callback.kind,
            start: callback.start,
            duration: callback.duration,
            cancelled: callback.cancelled,
        })
    }
}

struct Slot<C> {
    packet: [u32; 11],
    group: Option<Group<C>>,
    retired: Option<RetiredGroup>,
}

struct RetiredGroup {
    id: GroupId,
    kind: i32,
    state: GroupState,
    result: i32,
}

/// Native 4fc700/4fc7d0/4fc940/4fca80 group storage and ordinary scan rules.
/// Callback bodies, root/modal scheduling, actor ownership and gameplay RNG are external.
pub struct GroupScheduler<C> {
    slots: Vec<Slot<C>>,
    count: usize,
}

impl<C: Copy> Default for GroupScheduler<C> {
    fn default() -> Self {
        Self {
            slots: (0..256)
                .map(|_| Slot {
                    packet: [0; 11],
                    group: None,
                    retired: None,
                })
                .collect(),
            count: 0,
        }
    }
}

impl<C: Copy> GroupScheduler<C> {
    pub fn allocate(
        &mut self,
        kind: i32,
        packet: Option<[u32; 11]>,
        auto_release: bool,
        root: &mut (impl GroupRoot + ?Sized),
    ) -> Option<GroupId> {
        if self.count >= 246 {
            root.overload();
        }
        let index = self.slots.iter().position(|slot| slot.group.is_none())?;
        let id = GroupId {
            slot: index,
            generation: next_generation(root.generation()),
        };
        let slot = &mut self.slots[index];
        slot.retired = None;
        if let Some(packet) = packet {
            slot.packet = packet;
        } else {
            // Retirement clears callbacks, not the remaining packet words.
            slot.packet[2] = u32::MAX;
        }
        slot.group = Some(Group {
            id,
            kind,
            state: GroupState::Queued,
            result: 0,
            auto_release,
            callbacks: Vec::new(),
        });
        self.count += 1;
        Some(id)
    }

    pub fn register(
        &mut self,
        id: GroupId,
        kind: GroupCallback<C>,
        delay: f32,
        duration: f32,
        root: &mut (impl GroupRoot + ?Sized),
    ) -> Option<usize> {
        let group = self.group_mut(id)?;
        let index = group.callbacks.len();
        // A first actor-return callback would read outside the callback prefix.
        if index == 32 || (index == 0 && matches!(kind, GroupCallback::ActorReturn(_))) {
            return None;
        }
        group.callbacks.push(Callback {
            kind,
            generation: next_generation(root.generation()),
            state: GroupState::Queued,
            start: 0.,
            delay,
            duration,
            result: 0,
            cancelled: false,
        });
        Some(index)
    }

    pub fn start(&mut self, id: GroupId, now: f32) -> bool {
        let Some(group) = self.group_mut(id) else {
            return false;
        };
        group.state = GroupState::Running;
        if let Some(first) = group.callbacks.first_mut() {
            first.state = GroupState::Running;
            first.start = now;
        }
        true
    }

    pub fn cancel(&mut self, id: GroupId) -> bool {
        let Some(group) = self.group_mut(id) else {
            return false;
        };
        group.auto_release = true;
        for callback in &mut group.callbacks {
            callback.cancelled = true;
        }
        true
    }

    pub fn retire(&mut self, id: GroupId) -> bool {
        let Some(group) = self.group(id) else {
            return false;
        };
        // Native retirement clears callbacks, not the header observed by completion polling.
        let retired = RetiredGroup {
            id,
            kind: group.kind,
            state: group.state,
            result: group.result,
        };
        self.slots[id.slot].retired = Some(retired);
        self.slots[id.slot].group = None;
        self.count -= 1;
        true
    }

    pub fn active_count(&self) -> usize {
        self.count
    }

    pub fn is_allocated(&self, id: GroupId) -> bool {
        self.group(id).is_some()
    }

    pub fn state(&self, id: GroupId) -> Option<GroupState> {
        self.group(id)
            .map(|group| group.state)
            .or_else(|| self.retired(id).map(|retired| retired.state))
    }

    pub fn running_groups(&self) -> Vec<(GroupId, C)> {
        self.slots
            .iter()
            .filter_map(|slot| {
                let group = slot.group.as_ref()?;
                if group.state != GroupState::Running {
                    return None;
                }
                let payload = group.callbacks.first()?.kind.payload();
                Some((group.id, payload))
            })
            .collect()
    }

    pub fn running_at(&self, slot: usize) -> Option<(GroupId, C)> {
        let group = self.slots.get(slot)?.group.as_ref()?;
        if group.state != GroupState::Running {
            return None;
        }
        let payload = group.callbacks.first()?.kind.payload();
        Some((group.id, payload))
    }

    pub fn finish_first_callback(&mut self, id: GroupId, result: i32) -> bool {
        let Some(callback) = self
            .group_mut(id)
            .and_then(|group| group.callbacks.first_mut())
            .filter(|callback| callback.state == GroupState::Running)
        else {
            return false;
        };
        callback.result = result;
        callback.state = GroupState::Finished;
        true
    }

    /// Native 4fca80 retires a completed auto-release group on the scan after
    /// its final callback finishes, returning the retired GroupId if retired.
    pub fn retire_if_finished_at(&mut self, slot: usize) -> Option<GroupId> {
        let (id, auto_release, result) = {
            let group = self.slots.get(slot)?.group.as_ref()?;
            if group.state != GroupState::Running
                || group.callbacks.is_empty()
                || !group
                    .callbacks
                    .iter()
                    .all(|callback| callback.state == GroupState::Finished)
            {
                return None;
            }
            let last = group.callbacks.len() - 1;
            let result = if matches!(group.callbacks[last].kind, GroupCallback::ActorReturn(_)) {
                group.callbacks[last.saturating_sub(1)].result
            } else {
                group.callbacks[last].result
            };
            (group.id, group.auto_release, result)
        };
        let group = self.slots[slot].group.as_mut().unwrap();
        group.result = result;
        group.state = GroupState::Finished;
        if auto_release {
            self.retire(id);
            Some(id)
        } else {
            None
        }
    }

    pub fn complete_group(&mut self, id: GroupId, result: i32) -> bool {
        let Some(group) = self.group_mut(id) else {
            return false;
        };
        for callback in &mut group.callbacks {
            callback.state = GroupState::Finished;
        }
        group.state = GroupState::Finished;
        group.result = result;
        if group.auto_release {
            self.retire(id);
        }
        true
    }

    pub fn packet(&self, id: GroupId) -> Option<&[u32; 11]> {
        self.kind(id)?;
        Some(&self.slots[id.slot].packet)
    }

    pub fn result(&self, id: GroupId) -> Option<i32> {
        if let Some(group) = self.group(id) {
            return (group.state == GroupState::Finished).then_some(group.result);
        }
        let retired = self.retired(id)?;
        (retired.state == GroupState::Finished).then_some(retired.result)
    }

    pub fn kind(&self, id: GroupId) -> Option<i32> {
        self.group(id)
            .map(|group| group.kind)
            .or_else(|| self.retired(id).map(|retired| retired.kind))
    }

    pub fn finish(&mut self, call: GroupInvocation<C>, result: i32) -> bool {
        let Some(callback) = self
            .group_mut(call.group)
            .and_then(|group| group.callbacks.get_mut(call.callback))
            .filter(|callback| {
                callback.generation == call.generation && callback.state == GroupState::Running
            })
        else {
            return false;
        };
        callback.result = result;
        callback.state = GroupState::Finished;
        true
    }

    pub(super) fn callback_at(
        &mut self,
        id: GroupId,
        index: usize,
        now: f32,
    ) -> Option<GroupInvocation<C>> {
        let group = self.group_mut(id)?;
        if group.state != GroupState::Running {
            return None;
        }
        group.callback_at(index, now)
    }

    pub fn scan(&mut self, now: f32, mut dispatch: impl FnMut(&mut Self, GroupInvocation<C>)) {
        for slot in 0..self.slots.len() {
            if !self.slots[slot]
                .group
                .as_ref()
                .is_some_and(|group| group.state == GroupState::Running)
            {
                continue;
            }
            for index in 0..32 {
                let Some(group) = self.slots[slot].group.as_mut() else {
                    break;
                };
                if index >= group.callbacks.len()
                    || (index > 0 && group.callbacks[index - 1].state == GroupState::Queued)
                {
                    break;
                }
                if group.callbacks[index].state == GroupState::Finished
                    && group
                        .callbacks
                        .iter()
                        .all(|c| c.state == GroupState::Finished)
                {
                    let last = group.callbacks.len() - 1;
                    group.result =
                        if matches!(group.callbacks[last].kind, GroupCallback::ActorReturn(_)) {
                            group.callbacks[last - 1].result
                        } else {
                            group.callbacks[last].result
                        };
                    group.state = GroupState::Finished;
                    if group.auto_release {
                        let id = group.id;
                        self.retire(id);
                        break;
                    }
                } else if let Some(call) = group.callback_at(index, now) {
                    dispatch(self, call);
                }
            }
        }
    }

    fn group(&self, id: GroupId) -> Option<&Group<C>> {
        self.slots
            .get(id.slot)?
            .group
            .as_ref()
            .filter(|group| group.id == id)
    }

    fn group_mut(&mut self, id: GroupId) -> Option<&mut Group<C>> {
        self.slots
            .get_mut(id.slot)?
            .group
            .as_mut()
            .filter(|group| group.id == id)
    }

    fn retired(&self, id: GroupId) -> Option<&RetiredGroup> {
        self.slots
            .get(id.slot)?
            .retired
            .as_ref()
            .filter(|retired| retired.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::combat::{
        CombatRng,
        resource_feedback::{FeedbackKind, ResourceFeedback},
        resources::{CombatVitals, ResourceNotice},
    };
    use crate::openpal3::states::stats::Resources;
    use serde::Deserialize;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Root {
        generation: u32,
        overloads: usize,
        register_overload_command: bool,
    }

    impl GroupRoot for Root {
        fn generation(&mut self) -> &mut u32 {
            &mut self.generation
        }
        fn overload(&mut self) {
            self.overloads += 1;
            if self.register_overload_command {
                next_generation(&mut self.generation);
            }
        }
    }

    #[derive(Clone, Copy)]
    enum Body {
        Producer,
        Number { source: usize, kind: FeedbackKind },
        Control { finish_at: f32, result: i32 },
        ActorReturn,
    }

    impl Body {
        fn address(self) -> &'static str {
            match self {
                Self::Producer => "0x20000800",
                Self::Number { .. } => "0x4fdb10",
                Self::Control { .. } => "0x20000900",
                Self::ActorReturn => "0x4fe600",
            }
        }
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct CallbackSnapshot {
        state: u8,
        generation: u32,
        start: f32,
        result: i32,
        cancelled: bool,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct Snapshot {
        index: usize,
        kind: i32,
        generation: u32,
        state: u8,
        result: i32,
        callbacks: Vec<CallbackSnapshot>,
    }

    fn snapshot<C: Copy>(pool: &GroupScheduler<C>) -> Vec<Snapshot> {
        pool.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                slot.group.as_ref().map(|group| Snapshot {
                    index,
                    kind: group.kind,
                    generation: group.id.generation,
                    state: group.state as u8,
                    result: group.result,
                    callbacks: group
                        .callbacks
                        .iter()
                        .map(|callback| CallbackSnapshot {
                            state: callback.state as u8,
                            generation: callback.generation,
                            start: callback.start,
                            result: callback.result,
                            cancelled: callback.cancelled,
                        })
                        .collect(),
                })
            })
            .collect()
    }

    fn assert_readouts<C: Copy>(pool: &GroupScheduler<C>, frame: &serde_json::Value) {
        let actual: Vec<_> = (0..3)
            .map(|index| {
                let slot = &pool.slots[index];
                let id = slot
                    .group
                    .as_ref()
                    .map(|group| group.id)
                    .or_else(|| slot.retired.as_ref().map(|retired| retired.id));
                let result = id.and_then(|id| pool.result(id));
                serde_json::json!({
                    "generation": id.map(|id| id.generation).unwrap_or(0),
                    "completed": result.is_some(),
                    "result": result.unwrap_or(0),
                })
            })
            .collect();
        assert_eq!(serde_json::json!(actual), frame["readouts"], "{frame}");
    }

    fn publish(
        pool: &mut GroupScheduler<Body>,
        root: &mut Root,
        notice: ResourceNotice,
        source: usize,
        now: f32,
    ) -> bool {
        let FeedbackKind::Number { .. } = notice.kind else {
            panic!("unexpected money notice");
        };
        let mut packet = [0; 11];
        packet[0] = 0x103;
        packet[2] = source as u32;
        packet[3] = source as u32;
        packet[10] = 1;
        let Some(id) = pool.allocate(6, Some(packet), true, root) else {
            return false;
        };
        pool.register(
            id,
            GroupCallback::Function(Body::Number {
                source,
                kind: notice.kind,
            }),
            0.,
            notice.duration,
            root,
        )
        .unwrap();
        pool.start(id, now);
        true
    }

    #[test]
    fn completion_remains_queryable_after_auto_retirement_until_the_slot_is_reused() {
        let mut pool = GroupScheduler::default();
        let mut root = Root::default();
        let id = pool.allocate(11, None, true, &mut root).unwrap();
        pool.register(id, GroupCallback::Function(()), 0., 2., &mut root);
        pool.start(id, 0.);
        pool.scan(0., |pool, call| {
            pool.finish(call, 1234);
        });
        assert_eq!(pool.result(id), None);
        pool.scan(1., |_, _| unreachable!());
        assert_eq!(pool.count, 0);
        assert_eq!(pool.result(id), Some(1234));
        let replacement = pool.allocate(6, None, true, &mut root).unwrap();
        assert_eq!(replacement.slot, id.slot);
        assert_eq!(pool.result(id), None);
    }

    #[test]
    fn earlier_holes_wait_for_next_scan_and_stale_completions_cannot_finish_the_replacement() {
        let mut pool = GroupScheduler::default();
        let mut root = Root::default();
        let hole = pool.allocate(19, None, true, &mut root).unwrap();
        let producer = pool.allocate(11, None, true, &mut root).unwrap();
        pool.register(producer, GroupCallback::Function(1), 0., 2., &mut root);
        pool.start(producer, 0.);
        pool.retire(hole);
        let mut calls = Vec::new();
        let mut old = None;
        pool.scan(0., |pool, call| {
            calls.push(call.kind.payload());
            let child = pool.allocate(6, None, true, &mut root).unwrap();
            assert_eq!(child.slot, hole.slot);
            pool.register(child, GroupCallback::Function(2), 0., 2., &mut root);
            pool.start(child, 0.);
            old = Some(call);
            pool.finish(call, 0);
        });
        assert_eq!(calls, [1]);
        pool.scan(0.1, |pool, call| {
            calls.push(call.kind.payload());
            pool.finish(call, 0);
        });
        assert_eq!(calls, [1, 2]);
        let replacement = pool.allocate(11, None, true, &mut root).unwrap();
        assert_eq!(replacement.slot, producer.slot);
        pool.register(replacement, GroupCallback::Function(3), 0., 2., &mut root);
        pool.start(replacement, 0.1);
        assert!(!pool.finish(old.unwrap(), 100));
        assert_eq!(pool.result(replacement), None);
    }

    #[test]
    fn overload_is_reported_before_success_or_exhaustion_and_registration_shares_generations() {
        let mut pool = GroupScheduler::default();
        let mut root = Root::default();
        for _ in 0..256 {
            pool.allocate(6, None, true, &mut root).unwrap();
        }
        assert_eq!(root.overloads, 10);
        let generation = root.generation;
        assert_eq!(pool.allocate(6, None, true, &mut root), None);
        assert_eq!((root.overloads, root.generation), (11, generation));
        let first = pool.slots[0].group.as_ref().unwrap().id;
        pool.register(first, GroupCallback::Function(0), 0., 2., &mut root);
        assert_eq!(
            pool.group(first).unwrap().callbacks[0].generation,
            generation + 1
        );
    }

    #[test]
    #[ignore = "requires PAL3_GROUP_CAPACITY_ORACLE, PAL3_GROUP_ROOT_REGISTRATION_ORACLE and PAL3_GROUP_SCAN_ORACLE"]
    fn original_group_pool_preserves_capacity_generation_packet_reuse_and_callback_limits() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_GROUP_CAPACITY_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let registered: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_GROUP_ROOT_REGISTRATION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for (controls, register_overload_command) in [(&native, false), (&registered, true)] {
            for case in controls["cases"].as_array().unwrap() {
                let mut pool = GroupScheduler::<()>::default();
                let mut root = Root {
                    register_overload_command,
                    ..Default::default()
                };
                for _ in 0..case["occupied"].as_u64().unwrap() {
                    pool.allocate(6, None, true, &mut root).unwrap();
                }
                for hole in case["holes"].as_array().unwrap() {
                    let id = pool.slots[hole.as_u64().unwrap() as usize]
                        .group
                        .as_ref()
                        .unwrap()
                        .id;
                    pool.retire(id);
                }
                root.generation = case["initial_generation"].as_u64().unwrap() as u32;
                root.overloads = 0;
                let expected = &case["result"];
                let allocated = pool.allocate(6, None, true, &mut root);
                assert_eq!(
                    allocated.map(|id| id.slot as i32).unwrap_or(-1),
                    expected["index"].as_i64().unwrap() as i32
                );
                assert_eq!(pool.count, expected["count"].as_u64().unwrap() as usize);
                assert_eq!(root.overloads, expected["modal"].as_array().unwrap().len());
                assert_eq!(
                    root.generation,
                    expected["generation"].as_u64().unwrap() as u32
                );
                if let Some(id) = allocated {
                    assert_eq!(
                        id.generation,
                        expected["group_generation"].as_u64().unwrap() as u32
                    );
                    assert_eq!(
                        pool.kind(id).unwrap(),
                        expected["kind"].as_i64().unwrap() as i32
                    );
                    assert_eq!(
                        pool.packet(id).unwrap()[2] as i32,
                        expected["source"].as_i64().unwrap() as i32
                    );
                    assert_eq!(
                        pool.group(id).unwrap().state as u8,
                        expected["state"].as_u64().unwrap() as u8
                    );
                }
            }
        }
        let mut pool = GroupScheduler::<()>::default();
        let mut root = Root::default();
        let packet =
            std::array::from_fn(|i| native["reuse"]["original_packet"][i].as_u64().unwrap() as u32);
        let first = pool.allocate(6, Some(packet), true, &mut root).unwrap();
        pool.retire(first);
        let second = pool.allocate(8, None, true, &mut root).unwrap();
        let retained: [u32; 11] =
            std::array::from_fn(|i| native["reuse"]["reused_packet"][i].as_i64().unwrap() as u32);
        assert_eq!(*pool.packet(second).unwrap(), retained);
        let scans: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_GROUP_SCAN_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut pool = GroupScheduler::<()>::default();
        let mut root = Root::default();
        let id = pool.allocate(11, None, true, &mut root).unwrap();
        let indices: Vec<_> = (0..33)
            .map(|_| {
                pool.register(id, GroupCallback::Function(()), 0., 2., &mut root)
                    .map(|index| index as i32)
                    .unwrap_or(-1)
            })
            .collect();
        assert_eq!(serde_json::json!(indices), scans["registration"]["indices"]);
        assert_eq!(
            root.generation,
            scans["registration"]["generation"].as_u64().unwrap() as u32
        );
        assert_eq!(
            pool.group(id).unwrap().callbacks.len(),
            scans["registration"]["count"].as_u64().unwrap() as usize
        );
    }

    #[test]
    #[ignore = "requires PAL3_GROUP_SCAN_ORACLE"]
    fn original_group_scans_preserve_dynamic_allocation_delays_completion_and_shared_rng() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_GROUP_SCAN_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["spawned"].as_array().unwrap() {
            let mut pool = GroupScheduler::default();
            let mut root = Root::default();
            let hole = case["earlier"]
                .as_bool()
                .unwrap()
                .then(|| pool.allocate(19, Some([0; 11]), true, &mut root).unwrap());
            let parent = pool.allocate(11, Some([0; 11]), true, &mut root).unwrap();
            pool.register(
                parent,
                GroupCallback::Function(Body::Producer),
                0.,
                2.,
                &mut root,
            );
            pool.start(parent, 0.);
            let resources = Resources {
                hp: 10000,
                qi: 10000,
                mp: 10000,
            };
            let mut vitals = CombatVitals::new(resources, resources);
            vitals.change_mp_with_notices(-5, true, |notice| {
                publish(&mut pool, &mut root, notice, 0, 0.)
            });
            if let Some(hole) = hole {
                pool.retire(hole);
            }
            let mut rng = CombatRng::new(1);
            let mut money = 200;
            let mut offsets = [0.; 11];
            let mut numbers = HashMap::new();
            for frame in case["frames"].as_array().unwrap() {
                let now = frame["now"].as_f64().unwrap() as f32;
                let mut dispatches = Vec::new();
                let mut texts = Vec::new();
                pool.scan(now, |pool, call| {
                    dispatches.push((
                        call.group.slot,
                        call.callback,
                        call.kind.payload().address(),
                    ));
                    match call.kind.payload() {
                        Body::Producer => {
                            vitals.change_hp_with_notices(-12, &mut money, true, |notice| {
                                publish(pool, &mut root, notice, 0, now)
                            });
                            pool.finish(call, 0);
                        }
                        Body::Number { source, kind } => {
                            let number = numbers.entry(call.group).or_insert_with(|| {
                                ResourceFeedback::new(kind, call.start, call.duration)
                            });
                            number
                                .advance(
                                    now,
                                    [10., 20., 30.],
                                    &mut offsets[source],
                                    &mut rng,
                                    |_| [0.25, 0.5],
                                    [800, 600],
                                )
                                .unwrap();
                            texts.push(kind.text("<Money>", "<Witch>"));
                            if number.finished() {
                                pool.finish(call, 0);
                            }
                        }
                        _ => unreachable!(),
                    }
                });
                assert_readouts(&pool, frame);
                assert_eq!(
                    serde_json::json!(dispatches),
                    frame["dispatches"],
                    "{case} {frame}"
                );
                assert_eq!(serde_json::json!(texts), frame["texts"], "{case} {frame}");
                assert_eq!(
                    snapshot(&pool),
                    serde_json::from_value::<Vec<Snapshot>>(frame["groups"].clone()).unwrap(),
                    "{case} {frame}"
                );
                assert_eq!(
                    root.generation,
                    frame["generation"].as_u64().unwrap() as u32
                );
                assert_eq!(rng.state(), frame["seed"].as_u64().unwrap() as u32);
                assert_eq!(rng.draws(), frame["draws"].as_u64().unwrap() as u32);
            }
        }
        for case in native["delays"].as_array().unwrap() {
            let mut pool = GroupScheduler::default();
            let mut root = Root::default();
            let id = pool
                .allocate(
                    11,
                    Some([0; 11]),
                    case["auto"].as_bool().unwrap(),
                    &mut root,
                )
                .unwrap();
            for index in 0..3 {
                let actor_return = index == 2 && case["actor_return"].as_bool().unwrap();
                let body = if actor_return {
                    GroupCallback::ActorReturn(Body::ActorReturn)
                } else {
                    GroupCallback::Function(Body::Control {
                        finish_at: if index == 0 {
                            case["finish_at"].as_f64().unwrap() as f32
                        } else {
                            0.
                        },
                        result: (index as i32 + 1) * 11,
                    })
                };
                let delay = match index {
                    0 => 0.,
                    1 => case["delay"].as_f64().unwrap() as f32,
                    _ => -1.,
                };
                pool.register(id, body, delay, 2., &mut root).unwrap();
            }
            pool.start(id, 0.);
            if case["cancel"].as_bool().unwrap() {
                pool.cancel(id);
            }
            for frame in case["frames"].as_array().unwrap() {
                let now = frame["now"].as_f64().unwrap() as f32;
                let mut dispatches = Vec::new();
                pool.scan(now, |pool, call| {
                    dispatches.push((
                        call.group.slot,
                        call.callback,
                        call.kind.payload().address(),
                    ));
                    match call.kind.payload() {
                        Body::Control { finish_at, result } if now >= finish_at => {
                            pool.finish(call, result);
                        }
                        Body::ActorReturn => {
                            pool.finish(call, 0);
                        }
                        _ => {}
                    }
                });
                assert_readouts(&pool, frame);
                assert_eq!(
                    serde_json::json!(dispatches),
                    frame["dispatches"],
                    "{case} {frame}"
                );
                assert_eq!(
                    snapshot(&pool),
                    serde_json::from_value::<Vec<Snapshot>>(frame["groups"].clone()).unwrap(),
                    "{case} {frame}"
                );
                assert_eq!(
                    root.generation,
                    frame["generation"].as_u64().unwrap() as u32
                );
            }
        }
    }

    #[test]
    fn running_groups_preserves_slot_order_and_complete_group_honors_auto_release() {
        let mut pool = GroupScheduler::<usize>::default();
        let mut root = Root::default();
        let first = pool.allocate(11, Some([0; 11]), false, &mut root).unwrap();
        let second = pool.allocate(11, Some([0; 11]), false, &mut root).unwrap();
        let guard = pool.allocate(19, Some([0; 11]), true, &mut root).unwrap();
        for (id, actor) in [(first, 5), (second, 0), (guard, 4)] {
            pool.register(id, GroupCallback::Function(actor), -1., 0., &mut root)
                .unwrap();
            assert!(pool.start(id, 0.));
        }
        assert_eq!(
            pool.running_groups(),
            vec![(first, 5), (second, 0), (guard, 4)]
        );

        // Auto-release guard retires immediately on completion; melee stays retained.
        assert!(pool.complete_group(guard, 0));
        assert!(!pool.is_allocated(guard));
        assert_eq!(pool.state(guard), Some(GroupState::Finished));
        assert!(pool.complete_group(first, 0));
        assert!(pool.is_allocated(first));
        assert_eq!(pool.state(first), Some(GroupState::Finished));
        assert_eq!(pool.running_groups(), vec![(second, 0)]);

        // While slot 0 is retained, a new allocation must take slot 2 (not 0).
        let before_retire = pool.allocate(11, Some([0; 11]), false, &mut root).unwrap();
        assert_eq!(before_retire.slot, 2);
        assert!(pool.retire(first));
        assert!(!pool.is_allocated(first));
        let after_retire = pool.allocate(11, Some([0; 11]), false, &mut root).unwrap();
        assert_eq!(after_retire.slot, 0);
    }

    #[test]
    fn live_slot_scan_matches_same_scan_later_slot_earlier_hole_and_next_scan_auto_retire() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Kind {
            Producer,
            Feedback,
        }
        let mut pool = GroupScheduler::<Kind>::default();
        let mut root = Root::default();

        // Slot 0: Producer; allocates Feedback into later slot 1 during scan 1 -> executes in scan 1!
        let p0 = pool.allocate(11, Some([0; 11]), false, &mut root).unwrap();
        assert_eq!(p0.slot, 0);
        pool.register(
            p0,
            GroupCallback::Function(Kind::Producer),
            -1.,
            0.,
            &mut root,
        )
        .unwrap();
        assert!(pool.start(p0, 0.));

        let mut executed = Vec::new();
        let mut feedback_id = None;
        for slot in 0..256 {
            pool.retire_if_finished_at(slot);
            let Some((id, kind)) = pool.running_at(slot) else {
                continue;
            };
            executed.push((slot, kind));
            match kind {
                Kind::Producer => {
                    let fb = pool.allocate(4, Some([0; 11]), true, &mut root).unwrap();
                    assert_eq!(fb.slot, 1);
                    pool.register(
                        fb,
                        GroupCallback::Function(Kind::Feedback),
                        -1.,
                        1.,
                        &mut root,
                    )
                    .unwrap();
                    assert!(pool.start(fb, 0.));
                    feedback_id = Some(fb);
                }
                Kind::Feedback => {
                    // Finish callback 0; group stays allocated until next scan's retire_if_finished_at.
                    assert!(pool.finish_first_callback(id, 0));
                    assert!(pool.is_allocated(id));
                }
            }
        }
        assert_eq!(executed, vec![(0, Kind::Producer), (1, Kind::Feedback)]);
        let fb1 = feedback_id.unwrap();

        // Free slot 0 to create an earlier hole, and put a Producer in slot 2.
        assert!(pool.complete_group(p0, 0));
        assert!(pool.retire(p0));
        let p2 = pool.allocate(11, Some([0; 11]), false, &mut root).unwrap();
        // Takes slot 0 first? Allocate dummy into slot 0, then p2 into slot 2, then retire dummy!
        let dummy = p2;
        assert_eq!(dummy.slot, 0);
        let p2 = pool.allocate(11, Some([0; 11]), false, &mut root).unwrap();
        assert_eq!(p2.slot, 2);
        pool.register(
            p2,
            GroupCallback::Function(Kind::Producer),
            -1.,
            0.,
            &mut root,
        )
        .unwrap();
        assert!(pool.start(p2, 0.));
        assert!(pool.retire(dummy));

        // Scan 2: slot 1 (fb1) auto-retires on retire_if_finished_at; slot 2 (p2) allocates fb2 into earlier hole slot 0 -> deferred to scan 3!
        let mut scan2 = Vec::new();
        let mut fb2_id = None;
        for slot in 0..256 {
            let retired = pool.retire_if_finished_at(slot);
            if slot == 1 {
                assert_eq!(retired, Some(fb1));
            }
            let Some((_, kind)) = pool.running_at(slot) else {
                continue;
            };
            scan2.push((slot, kind));
            if kind == Kind::Producer {
                let fb = pool.allocate(4, Some([0; 11]), true, &mut root).unwrap();
                assert_eq!(fb.slot, 0);
                pool.register(
                    fb,
                    GroupCallback::Function(Kind::Feedback),
                    -1.,
                    1.,
                    &mut root,
                )
                .unwrap();
                assert!(pool.start(fb, 0.));
                fb2_id = Some(fb);
            }
        }
        assert!(!pool.is_allocated(fb1));
        assert_eq!(pool.state(fb1), Some(GroupState::Finished));
        assert_eq!(scan2, vec![(2, Kind::Producer)]);

        // Scan 3: deferred slot 0 (fb2) runs before slot 2 (p2).
        let fb2 = fb2_id.unwrap();
        let mut scan3 = Vec::new();
        for slot in 0..256 {
            pool.retire_if_finished_at(slot);
            let Some((id, kind)) = pool.running_at(slot) else {
                continue;
            };
            scan3.push((slot, kind));
            if id == fb2 {
                assert!(pool.finish_first_callback(id, 0));
            }
        }
        assert_eq!(scan3, vec![(0, Kind::Feedback), (2, Kind::Producer)]);
    }
}
