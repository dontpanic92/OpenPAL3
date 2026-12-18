use std::{
    cell::{Cell, RefCell, RefMut},
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) fn next_effect_rand(seed: &mut u32) -> u32 {
    *seed = seed.wrapping_mul(214_013).wrapping_add(2_531_011);
    (*seed >> 16) & 0x7fff
}

pub(crate) struct Pal4CrtRandom {
    state: RefCell<u32>,
    fixed_seed: Cell<Option<u32>>,
}

impl Pal4CrtRandom {
    pub(crate) fn new() -> Self {
        Self {
            state: RefCell::new(1),
            fixed_seed: Cell::new(None),
        }
    }

    pub(crate) fn state(&self) -> RefMut<'_, u32> {
        self.state.borrow_mut()
    }

    pub(crate) fn set_seed_override(&self, seed: Option<u32>) {
        self.fixed_seed.set(seed);
        if let Some(seed) = seed {
            *self.state.borrow_mut() = seed;
        }
    }

    pub(crate) fn construct_emitter(&self) {
        *self.state.borrow_mut() = self.fixed_seed.get().unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as u32
        });
    }

    pub(crate) fn script_integer(&self, min: i32, max: i32) -> i32 {
        let draw = next_effect_rand(&mut self.state.borrow_mut()) as i32;
        let span = max.wrapping_sub(min);
        // Native divides by zero for equal bounds; keep the engine nonfatal.
        if span == 0 {
            min
        } else {
            min.wrapping_add(draw.wrapping_rem(span))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_random_uses_native_half_open_and_signed_bounds() {
        for (min, max, expected) in [
            (2, 5, 4),
            (5, 2, 7),
            (2, 2, 2),
            (-10, 10, -9),
            (0, 41, 0),
            (i32::MIN, i32::MAX, i32::MIN),
        ] {
            let rng = Pal4CrtRandom::new();
            assert_eq!(rng.script_integer(min, max), expected);
            assert_eq!(*rng.state(), 0x0029_e2c0);
        }
    }

    #[test]
    fn emitter_construction_reseeds_the_existing_script_stream() {
        let rng = Pal4CrtRandom::new();
        rng.set_seed_override(Some(1));
        assert_eq!(rng.script_integer(0, 100), 41);
        rng.construct_emitter();
        assert_eq!(next_effect_rand(&mut rng.state()), 41);
        assert_eq!(rng.script_integer(0, 100), 67);
        rng.construct_emitter();
        assert_eq!(rng.script_integer(0, 100), 41);
        rng.set_seed_override(None);
        assert_eq!(rng.script_integer(0, 100), 67);
    }
}
