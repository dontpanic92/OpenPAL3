use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Native PAL4 MT19937 with the original 69069 seed recurrence.
/// Cloning snapshots the stream; only the live owner shares it across battles.
#[derive(Debug)]
pub struct CombatRng {
    mt: Rc<RefCell<MtState>>,
}

#[derive(Debug, Clone)]
struct MtState {
    state: [u32; 624],
    index: usize,
}

impl Clone for CombatRng {
    fn clone(&self) -> Self {
        Self {
            mt: Rc::new(RefCell::new(self.mt.borrow().clone())),
        }
    }
}

pub(crate) struct LiveCombatRandom {
    stream: CombatRng,
    help_initialized: Cell<bool>,
}

impl LiveCombatRandom {
    pub(crate) fn new() -> Self {
        Self::with_seed(Self::ticks())
    }

    fn with_seed(seed: u32) -> Self {
        Self {
            stream: CombatRng::new(seed as u64),
            help_initialized: Cell::new(false),
        }
    }

    pub(crate) fn for_battle(&self, seed_override: Option<u64>) -> CombatRng {
        if let Some(seed) = seed_override {
            return CombatRng::new(seed);
        }
        CombatRng {
            mt: self.stream.mt.clone(),
        }
    }

    pub(crate) fn open_help(&self) {
        self.seed_on_first_help(Self::ticks);
    }

    #[cfg(windows)]
    fn ticks() -> u32 {
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn timeGetTime() -> u32;
        }
        unsafe { timeGetTime() }
    }

    #[cfg(not(windows))]
    fn ticks() -> u32 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u32
    }

    fn seed_on_first_help(&self, ticks: impl FnOnce() -> u32) {
        if !self.help_initialized.replace(true) {
            *self.stream.mt.borrow_mut() = MtState::seeded(ticks());
        }
    }
}

impl MtState {
    fn seeded(seed: u32) -> Self {
        let mut state = [0; 624];
        state[0] = seed;
        for i in 1..624 {
            state[i] = state[i - 1].wrapping_mul(69069);
        }
        Self { state, index: 624 }
    }
}

impl CombatRng {
    pub fn new(seed: u64) -> Self {
        Self {
            mt: Rc::new(RefCell::new(MtState::seeded(seed as u32))),
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        ((self.next_u32() as u64) << 32) | self.next_u32() as u64
    }

    pub fn next_u32(&mut self) -> u32 {
        let mut mt = self.mt.borrow_mut();
        if mt.index == 624 {
            for i in 0..624 {
                let pair = (mt.state[i] & 0x8000_0000) | (mt.state[(i + 1) % 624] & 0x7fff_ffff);
                mt.state[i] = mt.state[(i + 397) % 624]
                    ^ (pair >> 1)
                    ^ if pair & 1 != 0 { 0x9908_b0df } else { 0 };
            }
            mt.index = 0;
        }
        let mut value = mt.state[mt.index];
        mt.index += 1;
        value ^= value >> 11;
        value ^= (value << 7) & 0x9d2c_5680;
        value ^= (value << 15) & 0xefc6_0000;
        value ^ (value >> 18)
    }

    /// Returns a float in `[0.0, 1.0)`.
    pub fn next_f32(&mut self) -> f32 {
        self.next_probability_wide() as f32
    }

    pub(crate) fn next_probability_wide(&mut self) -> f64 {
        (self.next_u32() % 1000) as f64 * 0.001f32 as f64
    }

    /// Native 1,000-step interpolation between sorted endpoints.
    pub fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        let (min, max) = if min > max { (max, min) } else { (min, max) };
        let t = self.next_probability_wide();
        (min as f64 + (max as f64 - min as f64) * t) as f32
    }

    /// Returns an integer in `[min, max]` inclusive.
    pub fn range_i32(&mut self, min: i32, max: i32) -> i32 {
        if max <= min {
            return min;
        }
        let span = (max - min) as u32 + 1;
        min + (self.next_u32() % span) as i32
    }

    /// Samples even certain/impossible outcomes, matching native combat rolls.
    pub fn chance(&mut self, prob: f32) -> bool {
        self.next_f32() < prob
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_combat_stream_continues_across_battles_and_explicit_seeds_stay_isolated() {
        let owner = LiveCombatRandom::with_seed(1);
        assert_eq!(owner.for_battle(Some(42)).next_u32(), 2_205_006_796);
        {
            let mut first_battle = owner.for_battle(None);
            assert_eq!(first_battle.next_u32(), 3_796_174_982);
            assert_eq!(owner.for_battle(Some(42)).next_u32(), 2_205_006_796);
        }
        let mut next_battle = owner.for_battle(None);
        assert_eq!(next_battle.next_u32(), 4_182_529_786);
        assert_eq!(next_battle.clone().next_u32(), 2_180_050_607);
        assert_eq!(next_battle.next_u32(), 2_180_050_607);
    }

    #[test]
    fn first_help_open_reseeds_existing_live_handles_only() {
        let owner = LiveCombatRandom::with_seed(1);
        let mut live = owner.for_battle(None);
        let mut isolated = owner.for_battle(Some(1));
        assert_eq!(live.next_u32(), isolated.next_u32());

        owner.seed_on_first_help(|| 42);
        assert_eq!(live.next_u32(), 2_205_006_796);
        assert_eq!(isolated.next_u32(), 4_182_529_786);

        owner.seed_on_first_help(|| panic!("reopening Help cannot reseed MT"));
        let mut next = owner.for_battle(None);
        assert_eq!(next.next_u32(), 3_208_168_527);
    }

    #[test]
    fn help_opened_before_first_battle_supplies_its_seed() {
        let owner = LiveCombatRandom::with_seed(1);
        owner.seed_on_first_help(|| 42);
        assert_eq!(owner.for_battle(None).next_u32(), 2_205_006_796);
    }

    #[test]
    fn wide_probability_preserves_native_threshold_boundaries() {
        let mut rng = CombatRng::new(1);
        let protection_threshold = f32::from_bits(0x3f7b645b);
        let joint_threshold = f32::from_bits(0x3f49374c);
        let protection = rng.next_probability_wide();
        let joint = rng.next_probability_wide();
        assert_eq!(protection as f32, protection_threshold);
        assert_eq!(joint as f32, joint_threshold);
        assert!(protection < protection_threshold as f64);
        assert!(joint > joint_threshold as f64);
    }

    #[test]
    fn legacy_mt_matches_original_streams_across_multiple_twists() {
        for (seed, expected) in [
            (0, 0x79b4_da79_586c_df65),
            (1, 0x2b19_33bb_4008_8d43),
            (42, 0xfc3a_3c3f_464e_5106),
            (4357, 0x91c7_f61a_fe78_c012),
            (u32::MAX as u64, 0x45da_687a_ce90_d767),
        ] {
            let mut rng = CombatRng::new(seed);
            let mut checksum = 0xcbf2_9ce4_8422_2325u64;
            for _ in 0..2000 {
                checksum = (checksum ^ rng.next_u32() as u64).wrapping_mul(0x100_0000_01b3);
            }
            assert_eq!(checksum, expected, "seed {seed}");
        }
    }

    #[test]
    fn native_probability_grid_draws_for_certain_and_impossible_outcomes() {
        let mut rng = CombatRng::new(1);
        assert!(!rng.chance(0.));
        assert!(rng.chance(1.));
        assert_eq!(rng.next_u32(), 2_180_050_607);
        let mut rng = CombatRng::new(42);
        assert_eq!(rng.next_f32(), 796. * 0.001);
        assert_eq!(rng.next_u32(), 3_208_168_527);
    }

    #[test]
    fn native_range_keeps_interpolation_precision_and_draws_for_equal_bounds() {
        for (min, max, expected) in [
            (0.35, 0.90, 0x3f49_ad43),
            (0.90, 0.35, 0x3f49_ad43),
            (-2., 3., 0x3ffd_70a5),
            (1.5, 1.5, 0x3fc0_0000),
        ] {
            let mut rng = CombatRng::new(42);
            assert_eq!(rng.range_f32(min, max).to_bits(), expected);
            assert_eq!(rng.next_u32(), 3_208_168_527);
        }
    }
}
