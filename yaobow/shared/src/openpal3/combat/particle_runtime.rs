use std::rc::Rc;

use fileformats::pal3::particle::ParticleFile;

use super::effect_playback::PlaybackError;

/// Retained native 0x58-byte unit storage. Emission and physical updates are
/// separate kernels; reserving a slot does not create a live particle.
pub struct ParticleGroupState {
    pub(super) capacity: usize,
    pub(super) elapsed: f64,
    pub emitter_data: [u32; 10],
    pub(super) remainder: f64,
    pub(super) live: usize,
    pub(super) units: Vec<[u32; 22]>,
}

impl ParticleGroupState {
    pub fn storage_for(&mut self, index: usize) -> Result<&mut [u32; 22], PlaybackError> {
        if index >= self.capacity {
            return Err(PlaybackError::InvalidParameters);
        }
        if index >= self.units.len() {
            let count = index + 1;
            self.units
                .try_reserve(count - self.units.len())
                .map_err(|_| PlaybackError::AllocationFailed)?;
            // Do not reproduce uninitialized native unit fields.
            self.units.resize(count, [0; 22]);
        }
        Ok(&mut self.units[index])
    }

    pub(super) fn reset(&mut self) {
        self.elapsed = 0.;
        self.remainder = 0.;
        self.live = 0;
        for unit in &mut self.units {
            unit[0] = 0;
        }
    }
}

/// gbParticleEffect's retained CPU state, not a Particle rendering backend.
/// Arithmetic matches the precision-64 CPU controls; live-device floating-point
/// mode and rendering still need validation before EffectWorld admission.
pub struct ParticleRuntime {
    definition: Rc<ParticleFile>,
    groups: Vec<ParticleGroupState>,
    elapsed: f64,
    pending: f64,
    transform: [f32; 16],
    failure: Option<PlaybackError>,
}

impl ParticleRuntime {
    pub fn new(definition: Rc<ParticleFile>) -> Result<Self, PlaybackError> {
        if !matches!(definition.version, 0x10000 | 0x10001)
            || definition.capacity_per_group.checked_mul(0x58).is_none()
            || definition.groups.iter().any(|group| {
                group.parameter as usize >= definition.parameters.len()
                    || group.emitter as usize >= definition.emitters.len()
            })
        {
            return Err(PlaybackError::InvalidParameters);
        }

        let mut groups = Vec::new();
        groups
            .try_reserve_exact(definition.groups.len())
            .map_err(|_| PlaybackError::AllocationFailed)?;
        for _ in &definition.groups {
            groups.push(ParticleGroupState {
                capacity: definition.capacity_per_group as usize,
                elapsed: 0.,
                emitter_data: [0; 10],
                remainder: 0.,
                live: 0,
                // Materialize units on demand, retaining storage across reset.
                units: Vec::new(),
            });
        }
        Ok(Self {
            definition,
            groups,
            elapsed: -1.,
            pending: 0.,
            transform: std::array::from_fn(|i| if i % 5 == 0 { 1. } else { 0. }),
            failure: None,
        })
    }

    pub fn elapsed(&self) -> f64 {
        self.elapsed
    }

    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    pub fn live_count(&self) -> usize {
        self.groups.iter().map(|group| group.live).sum()
    }

    pub(super) fn group_has_particles(&self, index: usize) -> bool {
        self.groups.get(index).is_some_and(|group| group.live != 0)
    }

    /// One selected render-queue group, without choosing queue order or advancing
    /// simulation. Supply the camera view for baked-world units, or the captured
    /// queue matrix for local units. Packets already contain camera-space vertices.
    pub fn prepare_group_draw(
        &self,
        par: &str,
        index: usize,
        matrix: &[f32; 16],
    ) -> Result<Option<super::particle_draw::ParticleDrawPacket>, PlaybackError> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        let group = self
            .groups
            .get(index)
            .ok_or(PlaybackError::InvalidParameters)?;
        if group.live == 0 {
            return Ok(None);
        }
        super::particle_draw::prepare_group(par, &self.definition, index, group, matrix).map(Some)
    }

    pub fn reset(&mut self) {
        for group in &mut self.groups {
            group.reset();
        }
        self.elapsed = -1.;
        self.pending = 0.;
        self.failure = None;
    }

    /// Engine timestamps, not the visual manager's absolute f32 script clock.
    /// Native gbEngine's elapsed-time helper replaces delta >= 0.5 with 0.1f32.
    pub fn update_frame(
        &mut self,
        previous: f64,
        current: f64,
        scale: f32,
    ) -> Result<(), PlaybackError> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if !previous.is_finite() || !current.is_finite() || !scale.is_finite() {
            return Err(PlaybackError::InvalidClock);
        }
        if self.elapsed < 0. {
            self.elapsed = 0.;
            self.pending = 0.;
            return Ok(());
        }
        let raw = X87::from(current).add(X87::from(-previous));
        let delta = if !raw.negative && raw.significand != 0 && raw.exponent >= -1 {
            X87::from(f64::from(0.1f32))
        } else {
            raw
        }
        .multiply(X87::from(f64::from(scale)));
        let elapsed = delta.add(X87::from(self.elapsed)).store();
        let pending = delta.add(X87::from(self.pending)).store();
        if !elapsed.is_finite() || !pending.is_finite() {
            return Err(PlaybackError::InvalidClock);
        }
        self.elapsed = elapsed;
        self.pending = pending;
        Ok(())
    }

    /// Shared by UpdateInternal and Attach, before any render-queue work.
    /// A failed kernel blocks subsequent work until reset, rather than replaying
    /// an already partially processed frame.
    pub fn drain_with(
        &mut self,
        transform: [f32; 16],
        mut simulate: impl FnMut(
            &ParticleFile,
            usize,
            &mut ParticleGroupState,
            f64,
        ) -> Result<(), PlaybackError>,
    ) -> Result<bool, PlaybackError> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if self.pending <= 0. {
            return Ok(false);
        }
        if transform.iter().any(|value| !value.is_finite())
            || self.groups.iter().any(|group| {
                !group.elapsed.is_finite()
                    || !X87::from(group.elapsed)
                        .add(X87::from(self.pending))
                        .store()
                        .is_finite()
            })
        {
            return Err(PlaybackError::InvalidParameters);
        }
        self.transform = transform;
        for (index, group) in self.groups.iter_mut().enumerate() {
            group.elapsed = X87::from(group.elapsed)
                .add(X87::from(self.pending))
                .store();
            if let Err(error) = simulate(&self.definition, index, group, self.pending) {
                self.failure = Some(error);
                return Err(error);
            }
        }
        self.pending = 0.;
        Ok(true)
    }
}

// Finite x87 precision-64 arithmetic for particle clocks, curves and sampling.
// Preserve extended intermediates until each native store or integer conversion.
#[derive(Clone, Copy)]
pub(super) struct X87 {
    significand: u64,
    exponent: i32,
    negative: bool,
}

impl X87 {
    pub(super) fn from(value: f64) -> Self {
        debug_assert!(value.is_finite());
        let bits = value.to_bits();
        let exponent = ((bits >> 52) & 0x7ff) as i32;
        let significand = u128::from(bits & ((1 << 52) - 1));
        Self::rounded(
            if exponent == 0 {
                significand
            } else {
                significand | (1 << 52)
            },
            if exponent == 0 {
                -1074
            } else {
                exponent - 1075
            },
            bits >> 63 != 0,
        )
    }

    fn rounded(value: u128, scale: i32, negative: bool) -> Self {
        if value == 0 {
            return Self {
                significand: 0,
                exponent: 0,
                negative,
            };
        }
        let highest = 127 - value.leading_zeros();
        let mut exponent = scale + highest as i32;
        let mut significand = if highest < 63 {
            value << (63 - highest)
        } else {
            round_shift(value, highest - 63)
        };
        if significand >> 64 != 0 {
            significand >>= 1;
            exponent += 1;
        }
        Self {
            significand: significand as u64,
            exponent,
            negative,
        }
    }

    pub(super) fn multiply(self, other: Self) -> Self {
        Self::rounded(
            u128::from(self.significand) * u128::from(other.significand),
            self.exponent + other.exponent - 126,
            self.negative != other.negative,
        )
    }

    pub(super) fn divide(self, other: Self) -> Option<Self> {
        if other.significand == 0 {
            return None;
        }
        let negative = self.negative != other.negative;
        if self.significand == 0 {
            return Some(Self { negative, ..self });
        }
        let shift = if self.significand < other.significand {
            64
        } else {
            63
        };
        let numerator = u128::from(self.significand) << shift;
        let denominator = u128::from(other.significand);
        let quotient = numerator / denominator;
        let remainder = numerator % denominator;
        let mut significand = quotient
            + u128::from(
                remainder * 2 > denominator || (remainder * 2 == denominator && quotient & 1 != 0),
            );
        let mut exponent = self.exponent - other.exponent - i32::from(shift == 64);
        if significand >> 64 != 0 {
            significand >>= 1;
            exponent += 1;
        }
        Some(Self {
            significand: significand as u64,
            exponent,
            negative,
        })
    }

    pub(super) fn sqrt(self) -> Option<Self> {
        if self.significand == 0 {
            return Some(self);
        }
        if self.negative {
            return None;
        }
        let radicand = u128::from(self.significand) << (63 + self.exponent.rem_euclid(2));
        let root = radicand.isqrt();
        // The midpoint's square has a fractional quarter, so an integer
        // radicand cannot tie. Round before any subsequent f32/f64 store.
        let rounded = root + u128::from(radicand - root * root > root);
        Some(Self::rounded(
            rounded,
            self.exponent.div_euclid(2) - 63,
            false,
        ))
    }

    pub(super) fn compare(self, other: Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        if self.significand == 0 && other.significand == 0 {
            return Ordering::Equal;
        }
        if self.negative != other.negative {
            return if self.negative {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let order = (self.significand != 0, self.exponent, self.significand).cmp(&(
            other.significand != 0,
            other.exponent,
            other.significand,
        ));
        if self.negative {
            order.reverse()
        } else {
            order
        }
    }

    /// DLL _ftol truncates under a temporary control word. Reject counts outside
    /// signed 32-bit range rather than reproducing its unchecked low-word wrap.
    pub(super) fn truncate_i32(self) -> Option<i32> {
        self.truncate_i64()
            .and_then(|value| i32::try_from(value).ok())
    }

    pub(super) fn truncate_i64(self) -> Option<i64> {
        if self.significand == 0 || self.exponent < 0 {
            return Some(0);
        }
        if self.exponent > 63 {
            return None;
        }
        let magnitude = self.significand >> (63 - self.exponent);
        if self.negative && magnitude == 1 << 63 {
            Some(i64::MIN)
        } else {
            i64::try_from(magnitude)
                .ok()
                .map(|value| if self.negative { -value } else { value })
        }
    }

    pub(super) fn negate(self) -> Self {
        Self {
            negative: !self.negative,
            ..self
        }
    }

    pub(super) fn add(self, other: Self) -> Self {
        if self.significand == 0 && other.significand == 0 {
            return Self {
                negative: self.negative && other.negative,
                ..self
            };
        }
        if self.significand == 0 {
            return other;
        }
        if other.significand == 0 {
            return self;
        }
        let (large, small) =
            if (self.exponent, self.significand) >= (other.exponent, other.significand) {
                (self, other)
            } else {
                (other, self)
            };
        let shift = (large.exponent - small.exponent) as u32;
        let high = u128::from(large.significand) << 63;
        let low = u128::from(small.significand) << 63;
        let aligned = if shift == 0 {
            low
        } else if shift >= 128 {
            1
        } else {
            (low >> shift) | u128::from(low & ((1u128 << shift) - 1) != 0)
        };
        let result = if large.negative == small.negative {
            high + aligned
        } else {
            high - aligned
        };
        Self::rounded(result, large.exponent - 126, result != 0 && large.negative)
    }

    pub(super) fn store(self) -> f64 {
        let sign = u64::from(self.negative) << 63;
        let bits = if self.significand == 0 {
            0
        } else if self.exponent < -1022 {
            round_shift(u128::from(self.significand), (-1011 - self.exponent) as u32) as u64
        } else {
            let rounded = round_shift(u128::from(self.significand), 11) as u64;
            let exponent = self.exponent + i32::from(rounded == 1 << 53);
            if exponent > 1023 {
                0x7ff0000000000000
            } else {
                ((exponent + 1023) as u64) << 52 | (rounded & ((1 << 52) - 1))
            }
        };
        f64::from_bits(sign | bits)
    }

    pub(super) fn store_f32(self) -> f32 {
        let sign = u32::from(self.negative) << 31;
        let bits = if self.significand == 0 {
            0
        } else if self.exponent < -126 {
            round_shift(u128::from(self.significand), (-86 - self.exponent) as u32) as u32
        } else {
            let rounded = round_shift(u128::from(self.significand), 40) as u32;
            let exponent = self.exponent + i32::from(rounded == 1 << 24);
            if exponent > 127 {
                0x7f800000
            } else {
                ((exponent + 127) as u32) << 23 | (rounded & ((1 << 23) - 1))
            }
        };
        f32::from_bits(sign | bits)
    }
}

fn round_shift(value: u128, shift: u32) -> u128 {
    if shift == 0 {
        return value;
    }
    if shift >= 128 {
        return 0;
    }
    let result = value >> shift;
    let remainder = value & ((1u128 << shift) - 1);
    let half = 1u128 << (shift - 1);
    result + u128::from(remainder > half || (remainder == half && result & 1 != 0))
}

#[cfg(test)]
mod tests {
    use super::super::effect_instances::EffectInstancePool;
    use super::*;
    use fileformats::pal3::effect::EffectKind;

    fn definition(capacity: u32, groups: u32) -> Rc<ParticleFile> {
        let mut bytes = b"sgpar\0".to_vec();
        for word in [0x10001, capacity, 0, 0, 1f32.to_bits(), 1, 1, groups] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.resize(38 + 21560 + 32008 + groups as usize * 76, 0);
        Rc::new(ParticleFile::read(&bytes).unwrap())
    }

    fn identity() -> [f32; 16] {
        std::array::from_fn(|i| if i % 5 == 0 { 1. } else { 0. })
    }

    #[test]
    fn deferred_time_clamp_negative_debt_and_reset_preserve_native_boundaries() {
        let mut runtime = ParticleRuntime::new(definition(2, 1)).unwrap();
        runtime.update_frame(10., 20., 2.).unwrap();
        assert_eq!((runtime.elapsed, runtime.pending), (0., 0.));
        runtime.update_frame(0., 0.5, 2.).unwrap();
        assert_eq!(runtime.pending, f64::from(0.1f32) * 2.);
        runtime.update_frame(0., -0.25, 1.).unwrap();
        assert!(runtime.pending < 0.);
        assert!(
            !runtime
                .drain_with(identity(), |_, _, _, _| panic!())
                .unwrap()
        );
        runtime.update_frame(0., 0.125, 1.).unwrap();
        assert_eq!((runtime.elapsed, runtime.pending), (0., 0.));
        runtime.update_frame(0., 0.125, 1.).unwrap();
        let mut transform = identity();
        transform[12] = 37.;
        let mut calls = Vec::new();
        assert!(
            runtime
                .drain_with(transform, |_, index, group, delta| {
                    calls.push((index, group.elapsed, delta));
                    Ok(())
                })
                .unwrap()
        );
        assert_eq!(calls, [(0, 0.125, 0.125)]);
        assert!(
            !runtime
                .drain_with(identity(), |_, _, _, _| panic!())
                .unwrap()
        );
        runtime.reset();
        assert_eq!((runtime.elapsed, runtime.pending), (-1., 0.));
        assert_eq!(runtime.transform, transform);
    }

    #[test]
    fn invalid_inputs_do_not_mutate_and_partial_kernel_failures_require_reset() {
        let mut runtime = ParticleRuntime::new(definition(2, 2)).unwrap();
        assert_eq!(
            runtime.update_frame(f64::NAN, 1., 1.),
            Err(PlaybackError::InvalidClock)
        );
        assert_eq!(runtime.elapsed, -1.);
        runtime.update_frame(0., 0., 1.).unwrap();
        runtime.update_frame(0., 0.25, 1.).unwrap();
        assert_eq!(
            runtime.update_frame(0., f64::INFINITY, 1.),
            Err(PlaybackError::InvalidClock)
        );
        assert_eq!((runtime.elapsed, runtime.pending), (0.25, 0.25));
        assert_eq!(
            runtime.update_frame(f64::MAX, -f64::MAX, f32::MAX),
            Err(PlaybackError::InvalidClock)
        );
        assert_eq!((runtime.elapsed, runtime.pending), (0.25, 0.25));
        let bad = [f32::NAN; 16];
        assert_eq!(
            runtime.drain_with(bad, |_, _, _, _| panic!()),
            Err(PlaybackError::InvalidParameters)
        );
        let mut calls = Vec::new();
        assert_eq!(
            runtime.drain_with(identity(), |_, index, _, _| {
                calls.push(index);
                if index == 1 {
                    Err(PlaybackError::AllocationFailed)
                } else {
                    Ok(())
                }
            }),
            Err(PlaybackError::AllocationFailed)
        );
        assert_eq!(calls, [0, 1]);
        assert_eq!(
            runtime.update_frame(0., 0.25, 1.),
            Err(PlaybackError::AllocationFailed)
        );
        assert_eq!(
            runtime.drain_with(identity(), |_, _, _, _| panic!()),
            Err(PlaybackError::AllocationFailed)
        );
        assert_eq!(runtime.pending, 0.25);
        runtime.reset();
        runtime.update_frame(0., 0., 1.).unwrap();
        assert_eq!(runtime.elapsed, 0.);
        let mut invalid = definition(u32::MAX, 1);
        assert!(matches!(
            ParticleRuntime::new(invalid.clone()),
            Err(PlaybackError::InvalidParameters)
        ));
        Rc::get_mut(&mut invalid).unwrap().capacity_per_group = 0;
        Rc::get_mut(&mut invalid).unwrap().groups[0].parameter = 1;
        assert!(matches!(
            ParticleRuntime::new(invalid),
            Err(PlaybackError::InvalidParameters)
        ));
    }

    #[test]
    fn clock_products_retain_precision_until_native_double_stores() {
        let mut runtime = ParticleRuntime::new(definition(0, 0)).unwrap();
        runtime.update_frame(0., 0., 0.1).unwrap();
        runtime.update_frame(0., 0.5, 0.1).unwrap();
        runtime.update_frame(0., 0.1, 0.1).unwrap();
        assert_eq!(
            runtime.elapsed.to_bits(),
            (1066695393u64 << 32) | 1331439863
        );
    }

    #[test]
    fn pooled_reuse_retains_storage_but_collection_and_clear_release_owners() {
        let file = definition(4, 1);
        let weak = Rc::downgrade(&file);
        let mut pool = EffectInstancePool::new(0.).unwrap();
        let id = pool
            .insert_with(EffectKind::Particle, 7, 1, |_| {
                Ok(ParticleRuntime::new(file.clone()).unwrap())
            })
            .unwrap();
        drop(file);
        let runtime = pool.payload_mut(id).unwrap();
        assert!(runtime.groups[0].storage_for(4).is_err());
        runtime.groups[0].storage_for(3).unwrap().fill(42);
        runtime.groups[0].live = 1;
        runtime.groups[0].emitter_data.fill(17);
        let buffer = runtime.groups[0].units.as_ptr();
        pool.advance_to(1., |_, _, _| Ok(true)).unwrap();
        let reused = pool
            .insert_with(EffectKind::Particle, 7, 2, |old| {
                let mut runtime = old.unwrap();
                runtime.reset();
                Ok(runtime)
            })
            .unwrap();
        assert!(pool.instance(id).is_err());
        let runtime = pool.payload_mut(reused).unwrap();
        assert_eq!(runtime.groups[0].units.as_ptr(), buffer);
        assert_eq!(runtime.groups[0].units[3][0], 0);
        assert_eq!(runtime.groups[0].units[3][1..], [42; 21]);
        assert_eq!(runtime.groups[0].emitter_data, [17; 10]);
        assert_eq!(runtime.groups[0].live, 0);
        assert!(pool.collect_finished().is_empty());
        pool.advance_to(2., |_, _, _| Ok(true)).unwrap();
        let retired = pool.collect_finished();
        assert!(weak.upgrade().is_some());
        drop(retired);
        assert!(weak.upgrade().is_none());
        let file = definition(0, 1);
        let weak = Rc::downgrade(&file);
        pool.insert_with(EffectKind::Particle, 8, 3, |_| {
            Ok(ParticleRuntime::new(file).unwrap())
        })
        .unwrap();
        let cleared = pool.clear();
        assert!(weak.upgrade().is_some());
        drop(cleared);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    #[ignore = "requires PAL3_PARTICLE_RUNTIME_ORACLE and PAL3_ASSET_PATH"]
    fn original_particle_lifetimes_and_deferred_group_clocks_match() {
        use common::store_ext::StoreExt2;
        use serde_json::{Value, json};
        let fixture: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTICLE_RUNTIME_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        assert_eq!(fixture["fpu_control_word"].as_u64().unwrap() & 0xf00, 0x300);
        let words = |value: &Value| {
            value
                .as_array()
                .unwrap()
                .iter()
                .map(|w| u32::try_from(w.as_u64().unwrap()).unwrap())
                .collect::<Vec<_>>()
        };
        let double = |value: f64| {
            let bits = value.to_bits();
            [bits as u32, (bits >> 32) as u32]
        };
        let mut states = 0;
        let mut sources = std::collections::BTreeSet::new();
        for case in fixture["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let bytes = if let Some(input) = case["input"].as_array() {
                input
                    .iter()
                    .map(|b| u8::try_from(b.as_u64().unwrap()).unwrap())
                    .collect()
            } else {
                sources.insert(name.to_owned());
                vfs.read_to_end(format!("/basedata/basedata/{}", name.replace('\\', "/")))
                    .unwrap()
            };
            let definition = Rc::new(ParticleFile::read(&bytes).unwrap());
            let mut runtime = ParticleRuntime::new(definition).unwrap();
            for frame in case["frames"].as_array().unwrap() {
                let action = &frame["action"];
                let mut group_calls = Vec::new();
                let mut matrix_reads = 0;
                let mut time_reads = 0;
                let mut unit_steps = 0;
                match action[0].as_str().unwrap() {
                    "snapshot" => {}
                    "clock_seed" => {
                        runtime.elapsed = f64::from_bits(action[1].as_u64().unwrap());
                        runtime.pending = f64::from_bits(action[2].as_u64().unwrap());
                    }
                    "tick" => {
                        time_reads = usize::from(runtime.elapsed >= 0.);
                        runtime
                            .update_frame(
                                f64::from_bits(action[1].as_u64().unwrap()),
                                f64::from_bits(action[2].as_u64().unwrap()),
                                f32::from_bits(action[3].as_u64().unwrap() as u32),
                            )
                            .unwrap();
                    }
                    "drain" | "attach" => {
                        let transform = words(&action[1])
                            .into_iter()
                            .map(f32::from_bits)
                            .collect::<Vec<_>>()
                            .try_into()
                            .unwrap();
                        matrix_reads = usize::from(runtime.drain_with(transform, |_, index, group, delta| {
                                    group_calls.push(json!({
                                        "group": index, "elapsed": double(group.elapsed), "delta": double(delta),
                                    }));
                                    unit_steps += group.live;
                                    Ok(())
                                }).unwrap());
                    }
                    "reset" => runtime.reset(),
                    "group_reset" => runtime.groups[action[1].as_u64().unwrap() as usize].reset(),
                    "poison" => {
                        for (index, group) in runtime.groups.iter_mut().enumerate() {
                            group.elapsed = 7.25 * (index + 1) as f64;
                            group.remainder = 0.375 * (index + 1) as f64;
                            group.emitter_data =
                                std::array::from_fn(|i| 0x3f000000 + index as u32 * 128 + i as u32);
                            group.live = 3.min(group.capacity);
                            let mut slots: Vec<_> = (0..group.live).collect();
                            if group.capacity > 0 && !slots.contains(&(group.capacity - 1)) {
                                slots.push(group.capacity - 1);
                            }
                            for slot in slots {
                                let unit = group.storage_for(slot).unwrap();
                                *unit = std::array::from_fn(|i| {
                                    0x3e000000 + index as u32 * 1024 + slot as u32 * 32 + i as u32
                                });
                                unit[0] = slot as u32 + 1;
                            }
                        }
                    }
                    other => panic!("unknown native action {other}"),
                }
                let expected = &frame["state"];
                let clock: Vec<_> = double(runtime.elapsed)
                    .into_iter()
                    .chain(double(runtime.pending))
                    .collect();
                assert_eq!(clock, words(&expected["clock"]), "{name}: {action}");
                assert_eq!(
                    runtime.transform.map(f32::to_bits),
                    words(&expected["transform"]).as_slice(),
                    "{name}: {action}"
                );
                assert_eq!(
                    json!(group_calls),
                    expected["group_calls"],
                    "{name}: {action}"
                );
                assert_eq!(
                    matrix_reads,
                    expected["matrix_reads"].as_u64().unwrap() as usize
                );
                assert_eq!(
                    time_reads,
                    expected["time_reads"].as_u64().unwrap() as usize
                );
                assert_eq!(
                    unit_steps,
                    expected["unit_steps"].as_u64().unwrap() as usize
                );
                let groups = expected["groups"].as_array().unwrap();
                assert_eq!(runtime.groups.len(), groups.len());
                for (group, expected) in runtime.groups.iter().zip(groups) {
                    assert_eq!(
                        double(group.elapsed),
                        words(&expected["elapsed"]).as_slice()
                    );
                    assert_eq!(
                        double(group.remainder),
                        words(&expected["remainder"]).as_slice()
                    );
                    assert_eq!(
                        group.emitter_data,
                        words(&expected["emitter_data"]).as_slice()
                    );
                    assert_eq!(group.live, expected["live"].as_u64().unwrap() as usize);
                    for unit in expected["units"].as_array().unwrap() {
                        let slot = unit["slot"].as_u64().unwrap() as usize;
                        let actual = group.units.get(slot).copied().unwrap_or([0; 22]);
                        assert_eq!(
                            actual,
                            words(&unit["words"]).as_slice(),
                            "{name}: {action}, slot {slot}"
                        );
                    }
                }
                states += 1;
            }
            assert_eq!(case["allocations"], case["releases"]);
        }
        eprintln!(
            "Verified {states} native particle lifetime states across {} PAR assets",
            sources.len()
        );
    }
}
