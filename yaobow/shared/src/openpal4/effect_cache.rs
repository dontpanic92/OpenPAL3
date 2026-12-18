use std::collections::HashMap;

#[derive(Default)]
pub(super) struct ReleasedEffectRoots {
    // Per-name (released roots, cumulative releases).
    names: HashMap<String, (usize, u32)>,
    len: usize,
}

impl ReleasedEffectRoots {
    pub(super) fn take(&mut self, key: &str) -> bool {
        let Some((available, _)) = self.names.get_mut(key) else {
            return false;
        };
        if *available == 0 {
            return false;
        }
        *available -= 1;
        self.len -= 1;
        true
    }

    pub(super) fn release(&mut self, key: String) {
        let (available, releases) = self.names.entry(key).or_default();
        *available += 1;
        *releases = releases.wrapping_add(1);
        self.len += 1;
        // 0x62c7a0 evicts at count >= 32, keeping the last name on a frequency tie.
        if self.len >= 32 {
            let (_, (available, _)) = self
                .names
                .iter_mut()
                .filter(|(_, (available, _))| *available != 0)
                .max_by(|(a, (_, a_count)), (b, (_, b_count))| {
                    b_count.cmp(a_count).then_with(|| a.cmp(b))
                })
                .expect("the released root is available for eviction");
            *available -= 1;
            self.len -= 1;
        }
    }
}
