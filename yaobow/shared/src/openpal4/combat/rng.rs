/// Deterministic xorshift64* PRNG for reproducible PAL4 combat simulation and tests.
#[derive(Debug, Clone)]
pub struct CombatRng {
    state: u64,
}

impl CombatRng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// Returns a float in `[0.0, 1.0)`.
    pub fn next_f32(&mut self) -> f32 {
        (self.next_u32() % 10_000) as f32 / 10_000.0
    }

    /// Returns a float in `[min, max]`, matching native `(rand() % 1000) * 0.001` interpolation.
    pub fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        let t = (self.next_u32() % 1000) as f32 * 0.001;
        min + (max - min) * t
    }

    /// Returns an integer in `[min, max]` inclusive.
    pub fn range_i32(&mut self, min: i32, max: i32) -> i32 {
        if max <= min {
            return min;
        }
        let span = (max - min) as u32 + 1;
        min + (self.next_u32() % span) as i32
    }

    /// Returns `true` with probability `prob` (clamped to `[0.0, 1.0]`).
    pub fn chance(&mut self, prob: f32) -> bool {
        if prob <= 0.0 {
            return false;
        }
        if prob >= 1.0 {
            return true;
        }
        self.next_f32() < prob
    }
}
