use fileformats::pal3::effect::EffectKind;

const CAPACITY: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceError {
    InvalidClock,
    InvalidGroup,
    Exhausted,
    Full,
    StaleInstance,
    Initialization,
}

/// Share one allocator across visual managers, independently of actor groups.
pub struct EffectGroupIds {
    next: u32,
}

impl Default for EffectGroupIds {
    fn default() -> Self {
        Self { next: 1 }
    }
}

impl EffectGroupIds {
    /// Native 0x4ce340 allocates only when the requested visual handle is zero.
    pub fn resolve(&mut self, requested: u32) -> Result<u32, InstanceError> {
        if requested != 0 {
            return Ok(requested);
        }
        // Do not reproduce the native wraparound aliasing an older live group.
        if self.next == u32::MAX {
            return Err(InstanceError::Exhausted);
        }
        let group = self.next;
        self.next += 1;
        Ok(group)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectInstanceId {
    pub slot: usize,
    generation: u64,
}

pub struct EffectInstance<T> {
    pub kind: EffectKind,
    pub template_id: u32,
    pub group_id: u32,
    pub finished: bool,
    pub payload: T,
    generation: u64,
}

/// Native 0x4cdca0/0x4cdb70 slot ownership, not a particle or quad renderer.
/// Payload initialization must reset tracks/origin while retaining reusable
/// backend resources. An initialization error retires only that selected slot.
pub struct EffectInstancePool<T> {
    instances: Vec<Option<EffectInstance<T>>>,
    generation: u64,
    time: f32,
}

impl<T> EffectInstancePool<T> {
    pub fn new(now: f32) -> Result<Self, InstanceError> {
        if !now.is_finite() || now < 0. {
            return Err(InstanceError::InvalidClock);
        }
        Ok(Self {
            instances: Vec::new(),
            generation: 0,
            time: now,
        })
    }

    pub fn instances(&self) -> impl Iterator<Item = (EffectInstanceId, &EffectInstance<T>)> {
        self.instances
            .iter()
            .enumerate()
            .filter_map(|(slot, entry)| {
                entry.as_ref().map(|instance| {
                    (
                        EffectInstanceId {
                            slot,
                            generation: instance.generation,
                        },
                        instance,
                    )
                })
            })
    }

    pub(super) fn active_payloads_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.instances
            .iter_mut()
            .flatten()
            .filter(|instance| !instance.finished)
            .map(|instance| &mut instance.payload)
    }

    pub fn instance(&self, id: EffectInstanceId) -> Result<&EffectInstance<T>, InstanceError> {
        self.instances
            .get(id.slot)
            .and_then(Option::as_ref)
            .filter(|instance| instance.generation == id.generation)
            .ok_or(InstanceError::StaleInstance)
    }

    pub fn payload_mut(&mut self, id: EffectInstanceId) -> Result<&mut T, InstanceError> {
        self.instances
            .get_mut(id.slot)
            .and_then(Option::as_mut)
            .filter(|instance| instance.generation == id.generation)
            .map(|instance| &mut instance.payload)
            .ok_or(InstanceError::StaleInstance)
    }

    pub fn insert_with(
        &mut self,
        kind: EffectKind,
        template_id: u32,
        group_id: u32,
        initialize: impl FnOnce(Option<T>) -> Result<T, InstanceError>,
    ) -> Result<EffectInstanceId, InstanceError> {
        if group_id == 0 {
            return Err(InstanceError::InvalidGroup);
        }
        let generation = self
            .generation
            .checked_add(1)
            .ok_or(InstanceError::Exhausted)?;
        let reusable = self.instances.iter().position(|entry| {
            entry.as_ref().is_some_and(|instance| {
                instance.finished && instance.kind == kind && instance.template_id == template_id
            })
        });
        if reusable.is_none()
            && self.instances.len() == CAPACITY
            && self.instances.iter().all(Option::is_some)
        {
            self.collect_finished();
        }
        let slot = reusable
            .or_else(|| self.instances.iter().position(Option::is_none))
            .unwrap_or(self.instances.len());
        if slot == CAPACITY {
            // Native falls back to clearing even live visuals. Fail closed
            // instead of evicting an unrelated active presentation.
            return Err(InstanceError::Full);
        }
        if slot == self.instances.len() {
            self.instances.push(None);
        }
        let old = self.instances[slot].take().map(|instance| instance.payload);
        let payload = initialize(old)?;
        self.generation = generation;
        self.instances[slot] = Some(EffectInstance {
            kind,
            template_id,
            group_id,
            finished: false,
            payload,
            generation,
        });
        Ok(EffectInstanceId { slot, generation })
    }

    pub(super) fn check_admission(&self, count: usize) -> Result<(), InstanceError> {
        let live = self
            .instances()
            .filter(|(_, instance)| !instance.finished)
            .count();
        if count > CAPACITY - live {
            return Err(InstanceError::Full);
        }
        self.generation
            .checked_add(count as u64)
            .ok_or(InstanceError::Exhausted)?;
        Ok(())
    }

    /// Native 0x4ce580 tests the manager's cached completion flag, not merely
    /// the object's ended flag. Completion becomes visible after its callback.
    pub fn group_active(&self, group_id: u32) -> bool {
        group_id != 0
            && self
                .instances()
                .any(|(_, instance)| instance.group_id == group_id && !instance.finished)
    }

    #[cfg(not(vita))]
    pub(super) fn remove_group(&mut self, group_id: u32) {
        for entry in &mut self.instances {
            if entry
                .as_ref()
                .is_some_and(|instance| instance.group_id == group_id)
            {
                *entry = None;
            }
        }
    }

    /// The callback may insert children into this pool before returning.
    /// Visit slots in order, including new later slots in this same scan.
    /// Equal clocks still dispatch; individual payload schedulers gate delta=0.
    pub fn advance_to(
        &mut self,
        now: f32,
        advance: impl FnMut(&mut Self, EffectInstanceId, f32) -> Result<bool, InstanceError>,
    ) -> Result<(), InstanceError> {
        self.advance_with(now, advance)
    }

    pub(super) fn advance_with<E: From<InstanceError>>(
        &mut self,
        now: f32,
        mut advance: impl FnMut(&mut Self, EffectInstanceId, f32) -> Result<bool, E>,
    ) -> Result<(), E> {
        if !now.is_finite() || now < self.time {
            return Err(InstanceError::InvalidClock.into());
        }
        self.time = now;
        for slot in 0..CAPACITY {
            let Some(instance) = self.instances.get(slot).and_then(Option::as_ref) else {
                continue;
            };
            if instance.finished {
                continue;
            }
            let id = EffectInstanceId {
                slot,
                generation: instance.generation,
            };
            let finished = advance(self, id, now)?;
            let instance = self.instances[slot]
                .as_mut()
                .filter(|instance| instance.generation == id.generation)
                .ok_or(InstanceError::StaleInstance)?;
            instance.finished = finished;
        }
        Ok(())
    }

    /// Native 0x4ceaf0 releases finished allocations, not active groups.
    pub fn collect_finished(&mut self) -> Vec<T> {
        self.instances
            .iter_mut()
            .filter(|entry| entry.as_ref().is_some_and(|instance| instance.finished))
            .filter_map(|entry| entry.take().map(|instance| instance.payload))
            .collect()
    }

    /// Explicit teardown, unlike an actor-group cancellation or graceful abort.
    pub fn clear(&mut self) -> Vec<T> {
        self.instances
            .iter_mut()
            .filter_map(|entry| entry.take().map(|instance| instance.payload))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};

    #[derive(serde::Serialize)]
    struct Payload {
        identity: u32,
        ended: bool,
        updates: u32,
        template_id: u32,
        position: Vec<f32>,
        group: u32,
    }

    struct OracleHost {
        templates: BTreeMap<u32, u32>,
        ids: EffectGroupIds,
        next_identity: u32,
        fail_template: Option<u32>,
        children: Option<(u32, Vec<u32>)>,
        events: Vec<Value>,
        groups: BTreeSet<u32>,
    }

    impl OracleHost {
        fn spawn(
            &mut self,
            pool: &mut EffectInstancePool<Payload>,
            templates: &[u32],
            position: &[f32],
            requested: u32,
        ) -> u32 {
            let group = self.ids.resolve(requested).unwrap();
            for &template in templates {
                let kind = match self.templates[&template] {
                    0x7ad15de0 => EffectKind::Callback,
                    0x6cf7f204 => EffectKind::Audio,
                    _ => unreachable!(),
                };
                let result = pool.insert_with(kind, template, group, |old| {
                    let identity = if let Some(old) = old {
                        old.identity
                    } else {
                        let identity = self.next_identity;
                        self.next_identity += 1;
                        self.events.push(json!(["initialize", identity, template]));
                        if self.fail_template == Some(template) {
                            self.events.push(json!(["release", identity]));
                            return Err(InstanceError::Initialization);
                        }
                        identity
                    };
                    self.events
                        .push(json!(["reset", identity, template, group, position]));
                    Ok(Payload {
                        identity,
                        ended: false,
                        updates: 0,
                        template_id: template,
                        position: position.to_vec(),
                        group,
                    })
                });
                if result.is_err() {
                    return 0;
                }
            }
            group
        }

        fn release(&mut self, payloads: Vec<Payload>) {
            for payload in payloads {
                self.events.push(json!(["release", payload.identity]));
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_EFFECT_INSTANCE_ORACLE"]
    fn original_visual_handles_reuse_child_scanning_failure_and_cleanup_match() {
        let path =
            std::env::var("PAL3_EFFECT_INSTANCE_ORACLE").expect("PAL3_EFFECT_INSTANCE_ORACLE");
        let fixtures: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let templates: BTreeMap<u32, u32> = fixtures["templates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|template| {
                (
                    template["template_id"].as_u64().unwrap() as u32,
                    template["kind"].as_u64().unwrap() as u32,
                )
            })
            .collect();
        let list = |value: &Value| -> Vec<u32> {
            value
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n.as_u64().unwrap() as u32)
                .collect()
        };
        for (case, trace) in fixtures["traces"].as_array().unwrap().iter().enumerate() {
            let mut pool = EffectInstancePool::new(0.).unwrap();
            let mut host = OracleHost {
                templates: templates.clone(),
                ids: EffectGroupIds::default(),
                next_identity: 1,
                fail_template: None,
                children: None,
                events: Vec::new(),
                groups: BTreeSet::from([0]),
            };
            for (frame, expected) in trace["frames"].as_array().unwrap().iter().enumerate() {
                host.events.clear();
                let action = &expected["action"];
                let mut returned = None;
                match action[0].as_str().unwrap() {
                    "spawn" => {
                        let position: Vec<f32> = action[2]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|v| v.as_f64().unwrap() as f32)
                            .collect();
                        let group = host.spawn(
                            &mut pool,
                            &list(&action[1]),
                            &position,
                            action[3].as_u64().unwrap() as u32,
                        );
                        host.groups.insert(group);
                        returned = Some(group);
                    }
                    "end" => {
                        let id = pool
                            .instances()
                            .find(|(_, instance)| json!(instance.payload.identity) == action[1])
                            .unwrap()
                            .0;
                        pool.payload_mut(id).unwrap().ended = true;
                    }
                    "tick" => pool
                        .advance_to(action[1].as_f64().unwrap() as f32, |pool, id, now| {
                            let payload = pool.payload_mut(id)?;
                            payload.updates += 1;
                            host.events.push(json!(["advance", payload.identity, now]));
                            let ended = payload.ended;
                            let group = payload.group;
                            if host
                                .children
                                .as_ref()
                                .is_some_and(|(who, _)| *who == payload.identity)
                            {
                                let (_, templates) = host.children.take().unwrap();
                                assert_eq!(host.spawn(pool, &templates, &[0.; 3], group), group);
                            }
                            Ok(ended)
                        })
                        .unwrap(),
                    "children" => {
                        host.children =
                            Some((action[1].as_u64().unwrap() as u32, list(&action[2])));
                    }
                    "fail" => host.fail_template = Some(action[1].as_u64().unwrap() as u32),
                    "collect" => host.release(pool.collect_finished()),
                    "clear" => host.release(pool.clear()),
                    _ => panic!("Unknown native action: {action}"),
                }
                let entries: Vec<Value> = pool
                    .instances()
                    .map(|(id, instance)| {
                        let kind = match instance.kind {
                            EffectKind::Callback => 0x7ad15de0u32,
                            EffectKind::Audio => 0x6cf7f204,
                            _ => unreachable!(),
                        };
                        json!({
                            "slot": id.slot, "kind": kind, "template_id": instance.template_id,
                            "group": instance.group_id, "finished": instance.finished,
                            "payload": instance.payload,
                        })
                    })
                    .collect();
                let groups: BTreeMap<String, bool> = host
                    .groups
                    .iter()
                    .map(|&group| (group.to_string(), pool.group_active(group)))
                    .collect();
                let actual = json!({
                    "action": action, "returned": returned, "events": host.events,
                    "state": { "count": entries.len(), "entries": entries, "groups": groups },
                });
                assert_eq!(actual, *expected, "case {case}, frame {frame}: {action}");
            }
        }
    }

    #[test]
    fn stale_epochs_failed_initialization_and_exhaustion_cannot_retarget_live_instances() {
        let mut ids = EffectGroupIds { next: u32::MAX - 1 };
        assert_eq!(ids.resolve(0), Ok(u32::MAX - 1));
        assert_eq!(ids.resolve(0), Err(InstanceError::Exhausted));
        assert_eq!(ids.resolve(71), Ok(71));
        let mut pool = EffectInstancePool::new(0.).unwrap();
        let old = pool
            .insert_with(EffectKind::Audio, 1, 1, |_| Ok(10))
            .unwrap();
        assert_eq!(
            pool.advance_to(f32::NAN, |_, _, _| panic!(
                "Invalid clocks must not dispatch"
            )),
            Err(InstanceError::InvalidClock),
        );
        pool.advance_to(1., |_, _, _| Ok(true)).unwrap();
        let new = pool
            .insert_with(EffectKind::Audio, 1, 2, |old| Ok(old.unwrap() + 1))
            .unwrap();
        assert_eq!(old.slot, new.slot);
        assert_eq!(pool.payload_mut(old), Err(InstanceError::StaleInstance));
        assert_eq!(pool.instance(new).unwrap().payload, 11);
        assert!(!pool.group_active(1));
        assert!(pool.group_active(2));
        assert_eq!(
            pool.insert_with(EffectKind::Audio, 2, 0, |_| panic!("Invalid group")),
            Err(InstanceError::InvalidGroup),
        );
        pool.advance_to(1., |_, _, _| Ok(true)).unwrap();
        assert_eq!(
            pool.insert_with(EffectKind::Audio, 1, 3, |_| Err(
                InstanceError::Initialization
            )),
            Err(InstanceError::Initialization),
        );
        assert!(pool.instances().next().is_none());
        assert_eq!(pool.payload_mut(new), Err(InstanceError::StaleInstance));
        pool.insert_with(EffectKind::Audio, 1, 4, |_| Ok(12))
            .unwrap();
        pool.generation = u64::MAX;
        assert_eq!(
            pool.insert_with(EffectKind::Audio, 2, 5, |_| panic!("Exhausted epochs")),
            Err(InstanceError::Exhausted),
        );
        assert!(pool.group_active(4));
    }

    #[test]
    fn full_pool_reclaims_finished_slots_without_evicting_any_live_group() {
        let mut pool = EffectInstancePool::new(0.).unwrap();
        for index in 0..CAPACITY {
            pool.insert_with(EffectKind::Audio, 1, index as u32 + 1, |_| Ok(index))
                .unwrap();
        }
        assert_eq!(
            pool.insert_with(EffectKind::Audio, 2, 9999, |_| panic!("Full pool")),
            Err(InstanceError::Full),
        );
        assert!(pool.group_active(1) && pool.group_active(CAPACITY as u32));
        pool.advance_to(0., |_, id, _| Ok(id.slot == 3 || id.slot == 5))
            .unwrap();
        let id = pool
            .insert_with(EffectKind::Audio, 2, 9999, |_| Ok(9999))
            .unwrap();
        assert_eq!(id.slot, 3);
        assert_eq!(pool.instances().count(), CAPACITY - 1);
        assert!(!pool.group_active(4) && !pool.group_active(6));
        assert!(pool.group_active(9999) && pool.group_active(1));
    }
}
