use std::collections::{HashMap, VecDeque};

use radiance::math::Vec3;

use super::effect_particles::ParticleEmissionControl;

pub(super) enum ReleasedEffectObject {
    ClumpColor([u8; 4]),
    Particle(ParticleEmissionControl),
    StraightAtlasElapsed(f32),
    Thunder { elapsed: f32, rows: Vec<[Vec3; 2]> },
}

#[derive(Default)]
pub(super) struct ReleasedEffectRoot {
    pub(super) objects: Vec<ReleasedEffectObject>,
}

#[derive(Default)]
struct ReleasedEffectName {
    roots: VecDeque<ReleasedEffectRoot>,
    releases: u32,
}

#[derive(Default)]
pub(super) struct ReleasedEffectRoots {
    names: HashMap<String, ReleasedEffectName>,
    len: usize,
}

impl ReleasedEffectRoots {
    #[cfg(test)]
    pub(super) fn available(&self, key: &str) -> usize {
        self.names.get(key).map_or(0, |entry| entry.roots.len())
    }

    pub(super) fn take(&mut self, key: &str) -> bool {
        self.take_root(key).is_some()
    }

    pub(super) fn take_root(&mut self, key: &str) -> Option<ReleasedEffectRoot> {
        // The native equal-name range is FIFO; lookup returns its first entry.
        let root = self.names.get_mut(key)?.roots.pop_front()?;
        self.len -= 1;
        Some(root)
    }

    pub(super) fn release(&mut self, key: String) {
        self.release_root(key, ReleasedEffectRoot::default());
    }

    pub(super) fn release_root(&mut self, key: String, root: ReleasedEffectRoot) {
        let entry = self.names.entry(key).or_default();
        entry.roots.push_back(root);
        entry.releases = entry.releases.wrapping_add(1);
        self.len += 1;
        // 0x62c7a0 evicts at count >= 32, choosing the last entry on a frequency tie.
        if self.len >= 32 {
            let (_, entry) = self
                .names
                .iter_mut()
                .filter(|(_, entry)| !entry.roots.is_empty())
                .max_by(|(a, a_entry), (b, b_entry)| {
                    b_entry
                        .releases
                        .cmp(&a_entry.releases)
                        .then_with(|| a.cmp(b))
                })
                .expect("the released root is available for eviction");
            entry.roots.pop_back();
            self.len -= 1;
        }
    }
}
