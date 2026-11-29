#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MagicSwordCharge {
    pub spell_id: u32,
    pub gain_per_marker: i32,
    pub charge: f32,
}

impl MagicSwordCharge {
    pub fn new(spell_id: u32, gain_per_marker: i32) -> Self {
        Self {
            spell_id,
            gain_per_marker,
            charge: 0.0,
        }
    }

    /// Native 0x50e9a1..0x50ea62: selected spell, zero-rate repair, unsigned
    /// gain, one f32 store and an upper-only cap. It precedes hit resolution.
    pub fn advance_marker(&mut self) {
        if self.spell_id == 0 {
            return;
        }
        if self.gain_per_marker == 0 {
            self.gain_per_marker = 1;
        }
        self.charge = (f64::from(self.charge) + f64::from(self.gain_per_marker as u32)) as f32;
        if self.charge > 200.0 {
            self.charge = 200.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_selected_spell_does_not_repair_rate_or_change_charge() {
        let mut state = MagicSwordCharge {
            spell_id: 0,
            gain_per_marker: 0,
            charge: 199.0,
        };
        state.advance_marker();
        assert_eq!((state.gain_per_marker, state.charge), (0, 199.0));
        state.spell_id = 2224;
        state.advance_marker();
        assert_eq!((state.gain_per_marker, state.charge), (1, 200.0));
    }

    #[test]
    #[ignore = "requires PAL3_SWORD_CHARGE_ORACLE"]
    fn native_magic_sword_marker_charge_matches_words_and_float_bits() {
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct State {
            bits: u32,
            gain: i32,
        }
        #[derive(Deserialize)]
        struct Case {
            spell: u32,
            gain: i32,
            initial: u32,
            equipped: bool,
            markers: [i32; 2],
            charges: Vec<State>,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SWORD_CHARGE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let mut state = MagicSwordCharge {
                spell_id: case.spell,
                gain_per_marker: case.gain,
                charge: f32::from_bits(case.initial),
            };
            for (frame, expected) in [10, 15, 20].into_iter().zip(&case.charges) {
                if case.equipped && case.markers.contains(&frame) {
                    state.advance_marker();
                }
                assert_eq!(
                    (state.charge.to_bits(), state.gain_per_marker),
                    (expected.bits, expected.gain),
                    "native charge {index} frame {frame}"
                );
            }
        }
        eprintln!(
            "Compared {} native magic-sword charging traces",
            oracle.cases.len()
        );
    }
}
