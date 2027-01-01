pub(super) const COUNT: usize = 10;
const INTERVAL: f32 = 1. / 30.;

#[derive(Clone, Copy, Default)]
pub(super) struct Ring {
    elapsed: f32,
    next: usize,
    valid: usize,
}

impl Ring {
    pub(super) fn advance(&mut self, delta_sec: f32) -> Option<(usize, bool)> {
        self.elapsed += delta_sec;
        if self.elapsed < INTERVAL {
            return None;
        }
        self.elapsed = 0.;
        let result = (self.next, self.valid == COUNT);
        self.next = (self.next + 1) % COUNT;
        self.valid = (self.valid + 1).min(COUNT);
        Some(result)
    }

    pub(super) fn draws(&self) -> impl Iterator<Item = (usize, u8)> + '_ {
        (0..self.valid).map(|age| {
            (
                (self.next + COUNT - 1 - age) % COUNT,
                (255 * (COUNT - age) / COUNT) as u8,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_ring_uses_inclusive_threshold_discards_remainder_and_wraps() {
        let mut ring = Ring::default();
        assert_eq!(ring.draws().count(), 0);
        assert_eq!(ring.advance(INTERVAL / 2.), None);
        assert_eq!(ring.advance(INTERVAL / 2.), Some((0, false)));
        assert_eq!(ring.advance(INTERVAL * 5.5), Some((1, false)));
        assert_eq!(ring.advance(INTERVAL / 2.), None);
        for slot in 2..COUNT {
            assert_eq!(ring.advance(INTERVAL), Some((slot, false)));
        }
        assert_eq!(ring.advance(INTERVAL), Some((0, true)));
        assert_eq!(
            ring.draws().collect::<Vec<_>>(),
            [
                (0, 255),
                (9, 229),
                (8, 204),
                (7, 178),
                (6, 153),
                (5, 127),
                (4, 102),
                (3, 76),
                (2, 51),
                (1, 25),
            ]
        );
    }
}
