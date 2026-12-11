use crosscom::ComRc;
use std::collections::VecDeque;

use crate::comdef::IAnimationEventObserver;

#[derive(Clone, Debug)]
pub struct AnimationEvent {
    pub name: String,
    pub tick: f32,
}

impl AnimationEvent {
    pub fn new(name: String, tick: f32) -> Self {
        Self { name, tick }
    }
}

pub struct AnimationEventManager {
    events: Vec<AnimationEvent>,
    events_fired: Vec<bool>,
    current_tick: f32,
    observers: Vec<ComRc<IAnimationEventObserver>>,
    capture_events: bool,
    pending_events: VecDeque<AnimationEvent>,
    capture_capacity: Option<usize>,
    capture_overflowed: bool,
}

impl AnimationEventManager {
    pub fn new() -> Self {
        Self {
            events: Vec::new(),
            events_fired: Vec::new(),
            current_tick: 0.0,
            observers: Vec::new(),
            capture_events: false,
            pending_events: VecDeque::new(),
            capture_capacity: None,
            capture_overflowed: false,
        }
    }

    pub fn set_events(&mut self, events: Vec<AnimationEvent>) {
        self.events_fired = vec![false; events.len()];
        self.events = events;
    }

    pub fn add_event(&mut self, event: AnimationEvent) {
        self.events.push(event);
        self.events_fired.push(false);
    }

    pub fn add_observer(&mut self, observer: ComRc<IAnimationEventObserver>) {
        self.observers.push(observer);
    }

    pub fn tick(&mut self, delta_sec: f32) {
        self.current_tick += delta_sec;
        self.fire_events();
    }

    fn fire_events(&mut self) {
        for (i, event) in self.events.iter().enumerate() {
            if !self.events_fired[i] && self.current_tick >= event.tick {
                for observer in self.observers.iter() {
                    observer.on_animation_event(&event.name);
                }

                self.events_fired[i] = true;
                if self.capture_events {
                    if self
                        .capture_capacity
                        .is_none_or(|capacity| self.pending_events.len() < capacity)
                    {
                        self.pending_events.push_back(event.clone());
                    } else {
                        self.capture_overflowed = true;
                    }
                }
            }
        }
    }

    pub fn tick_to(&mut self, timestamp: f32) {
        if timestamp.is_finite() && timestamp >= self.current_tick {
            self.current_tick = timestamp;
            self.fire_events();
        }
    }

    pub fn set_capture_events(&mut self, enabled: bool) {
        self.capture_events = enabled;
        self.pending_events.clear();
        self.capture_overflowed = false;
    }

    pub fn set_capture_capacity(&mut self, capacity: usize) {
        self.capture_capacity = Some(capacity);
        self.capture_overflowed |= self.pending_events.len() > capacity;
        self.pending_events.truncate(capacity);
    }

    pub fn capture_overflowed(&self) -> bool {
        self.capture_overflowed
    }

    pub fn capture_enabled(&self) -> bool {
        self.capture_events
    }

    pub fn take_events(&mut self) -> Vec<AnimationEvent> {
        self.pending_events.drain(..).collect()
    }

    pub fn pop_event(&mut self) -> Option<AnimationEvent> {
        self.pending_events.pop_front()
    }

    pub fn restart(&mut self) {
        self.pending_events.clear();
        self.capture_overflowed = false;
        self.reset();
    }

    pub fn reset(&mut self) {
        self.current_tick = 0.0;

        for fired in self.events_fired.iter_mut() {
            *fired = false;
        }
    }

    pub fn clear_observers(&mut self) {
        self.observers.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_events_follow_presented_pose_without_repeating_held_markers() {
        let mut manager = AnimationEventManager::new();
        manager.set_events(vec![
            AnimationEvent::new("work1".into(), 0.25),
            AnimationEvent::new("pause".into(), 0.5),
        ]);
        manager.set_capture_events(true);
        manager.tick_to(0.2);
        assert!(manager.take_events().is_empty());
        manager.tick_to(0.25);
        assert_eq!(manager.take_events()[0].name, "work1");
        manager.tick_to(0.25);
        assert!(manager.take_events().is_empty());
        manager.tick_to(0.75);
        assert_eq!(manager.take_events()[0].name, "pause");
        manager.tick_to(1.);
        assert!(manager.take_events().is_empty());
    }

    #[test]
    fn looping_preserves_queued_events_but_replay_discards_cancelled_events() {
        let mut manager = AnimationEventManager::new();
        manager.set_events(vec![AnimationEvent::new("work1".into(), 0.)]);
        manager.set_capture_events(true);
        manager.tick_to(0.);
        manager.reset();
        manager.tick_to(0.);
        assert_eq!(manager.take_events().len(), 2);
        manager.restart();
        manager.tick_to(0.);
        manager.restart();
        assert!(manager.take_events().is_empty());
        manager.tick_to(0.);
        assert_eq!(manager.take_events().len(), 1);
        manager.set_capture_events(false);
        manager.restart();
        manager.tick_to(0.);
        assert!(manager.take_events().is_empty());
    }

    #[test]
    fn bounded_capture_rejects_newest_and_reuses_space_without_retrying_dropped_events() {
        for capacity in [None, Some(7)] {
            let mut manager = AnimationEventManager::new();
            manager.set_events(
                (0..12)
                    .map(|index| AnimationEvent::new(index.to_string(), index as f32))
                    .collect(),
            );
            if let Some(capacity) = capacity {
                manager.set_capture_capacity(capacity);
            }
            manager.set_capture_events(true);
            manager.tick_to(8.);
            assert_eq!(manager.capture_overflowed(), capacity.is_some());
            assert_eq!(manager.pop_event().unwrap().name, "0");
            assert_eq!(manager.pop_event().unwrap().name, "1");
            manager.tick_to(8.);
            manager.tick_to(11.);
            let expected = if capacity.is_some() {
                vec!["2", "3", "4", "5", "6", "9", "10"]
            } else {
                vec!["2", "3", "4", "5", "6", "7", "8", "9", "10", "11"]
            };
            assert_eq!(
                manager
                    .take_events()
                    .iter()
                    .map(|event| event.name.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
            manager.tick_to(12.);
            assert!(manager.pop_event().is_none());
            manager.restart();
            assert!(!manager.capture_overflowed());
            manager.tick_to(0.);
            assert_eq!(manager.pop_event().unwrap().name, "0");
        }
    }
}
