use std::cmp::Ordering;

use fileformats::pal3::particle::{ParticleFile, ParticleParameters};

use super::{
    effect_playback::PlaybackError,
    particle_birth::{create_particle, native_byte},
    particle_emission::compute_emission_with_loop,
    particle_parameters::{sample_components, sample_curve},
    particle_runtime::{ParticleGroupState, ParticleRuntime, X87},
    particle_shapes::{ParticleEmitterShape, ParticleRng},
};

/// Original UpdateOneParticle, including its precision-64 lifetime comparison,
/// previous-size forces, parameter evolution and f32-delta ballistic integration.
/// Invalid numeric inputs leave the unit and RNG unchanged. Death updates only
/// the stored age; the group, not this function, removes the slot.
pub fn update_particle(
    parameters: &ParticleParameters,
    unit: &mut [u32; 22],
    delta: f64,
    rng: &mut ParticleRng,
) -> Result<bool, PlaybackError> {
    let old_age = f64::from_bits(u64::from(unit[2]) | (u64::from(unit[3]) << 32));
    if !old_age.is_finite() || !delta.is_finite() {
        return Err(PlaybackError::InvalidClock);
    }
    let lifetime = value(unit[4])?;
    let age = X87::from(delta).add(X87::from(old_age));
    let stored = age.store();
    if !stored.is_finite() {
        return Err(PlaybackError::InvalidClock);
    }
    let mut current = *unit;
    current[2] = stored.to_bits() as u32;
    current[3] = (stored.to_bits() >> 32) as u32;
    // FST stores f64 but retains the extended sum for this comparison.
    if age.compare(wide(lifetime)) != Ordering::Less {
        *unit = current;
        return Ok(false);
    }
    let time = finite(
        age.divide(wide(lifetime))
            .ok_or(PlaybackError::InvalidParameters)?
            .store_f32(),
    )?;
    let dt = wide(finite(delta as f32)?);
    let mut velocity = forces(parameters, &current, dt)?;
    let frames = i32::try_from(parameters.settings[10])
        .ok()
        .filter(|&count| count > 0)
        .ok_or(PlaybackError::InvalidParameters)?;
    let frame = X87::from(f64::from(frames))
        .multiply(wide(time))
        .truncate_i32()
        .ok_or(PlaybackError::InvalidParameters)?;
    current[5] = frame.min(frames - 1) as u32;
    current[16] = sample_components::<1>(&parameters.curves[0], time)?[0].to_bits();
    let spin = sample_components::<1>(&parameters.curves[1], time)?[0];
    let mut next = *rng;
    let random = next.integer(parameters.settings[4] as i32, parameters.settings[5] as i32)?;
    current[19] = finite(
        X87::from(f64::from(random))
            .add(wide(spin))
            .multiply(dt)
            .add(wide(value(current[19])?))
            .multiply(X87::from(f64::from(current[20] as i32)))
            .store_f32(),
    )?
    .to_bits();
    let alpha = sample_components::<1>(&parameters.curves[2], time)?[0];
    current[17] = alpha.to_bits();
    let [red, green, blue] =
        sample_curve(&parameters.curves[3], time)?.map(|v| native_byte(wide(v)));
    current[18] = u32::from_be_bytes([
        native_byte(wide(alpha).multiply(wide(255.))),
        red,
        green,
        blue,
    ]);

    let mut displacement = [0.; 3];
    for axis in 0..3 {
        displacement[axis] = finite(wide(velocity[axis]).multiply(dt).store_f32())?;
    }
    let gravity_delta = wide(value(parameters.header[1])?).multiply(dt);
    let gravity_stored = finite(gravity_delta.store_f32())?;
    let vertical =
        wide(displacement[1]).add(gravity_delta.multiply(dt).multiply(wide(0.5)).negate());
    velocity[1] = finite(
        wide(velocity[1])
            .add(wide(gravity_stored).negate())
            .store_f32(),
    )?;
    for (axis, distance) in [wide(displacement[0]), vertical, wide(displacement[2])]
        .into_iter()
        .enumerate()
    {
        current[13 + axis] =
            finite(distance.add(wide(value(current[13 + axis])?)).store_f32())?.to_bits();
    }
    current[7..10].copy_from_slice(&velocity.map(f32::to_bits));
    *unit = current;
    *rng = next;
    Ok(true)
}

fn forces(
    parameters: &ParticleParameters,
    unit: &[u32; 22],
    dt: X87,
) -> Result<[f32; 3], PlaybackError> {
    let mut velocity = [value(unit[7])?, value(unit[8])?, value(unit[9])?];
    let [x, y, z] = velocity.map(wide);
    let speed = x
        .multiply(x)
        .add(y.multiply(y))
        .add(z.multiply(z))
        .sqrt()
        .ok_or(PlaybackError::InvalidParameters)?;
    if speed.compare(wide(value(parameters.header[2])?)) != Ordering::Greater {
        return Ok(velocity);
    }
    let coefficient = wide(value(parameters.header[5])?);
    let mut force = [wide(0.); 3];
    if parameters.header[4] != 0 {
        let inverse = wide(1.)
            .divide(speed)
            .ok_or(PlaybackError::InvalidParameters)?;
        let scale = wide(value(unit[16])?).multiply(coefficient);
        for axis in 0..3 {
            let normalized = finite(inverse.multiply(wide(velocity[axis])).store_f32())?;
            force[axis] = axis_store(wide(normalized).multiply(scale), axis)?;
        }
    }
    for axis in 0..3 {
        let first = axis_store(force[axis].multiply(dt), axis)?;
        let damping = stored(coefficient.multiply(wide(velocity[axis])))?;
        let second = axis_store(damping.multiply(dt), axis)?;
        let total = axis_store(first.add(second), axis)?;
        velocity[axis] = finite(wide(velocity[axis]).add(total.negate()).store_f32())?;
    }
    Ok(velocity)
}

// The native helper retains X intermediates, but spills Y/Z to f32.
fn axis_store(value: X87, axis: usize) -> Result<X87, PlaybackError> {
    if axis == 0 { Ok(value) } else { stored(value) }
}

fn stored(value: X87) -> Result<X87, PlaybackError> {
    Ok(wide(finite(value.store_f32())?))
}

fn value(bits: u32) -> Result<f32, PlaybackError> {
    finite(f32::from_bits(bits))
}

fn finite(value: f32) -> Result<f32, PlaybackError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(PlaybackError::InvalidParameters)
    }
}

fn wide(value: f32) -> X87 {
    X87::from(f64::from(value))
}

/// The clock is already advanced by drain_with. Birth attempts share an explicit
/// caller budget; exceeding it rejects work, never silently caps native births.
/// Negative requests would run the native decrement loop through integer wrap.
#[cfg(test)]
pub(super) fn simulate_group(
    definition: &ParticleFile,
    index: usize,
    group: &mut ParticleGroupState,
    delta: f64,
    shape: &ParticleEmitterShape,
    shape_matrix: &[f32; 16],
    world: &[f32; 16],
    rng: &mut ParticleRng,
    birth_budget: &mut usize,
) -> Result<(), PlaybackError> {
    simulate_group_with_emission(
        definition,
        index,
        group,
        delta,
        shape,
        shape_matrix,
        world,
        rng,
        birth_budget,
        true,
        None,
    )
}

pub(super) fn simulate_group_with_emission(
    definition: &ParticleFile,
    index: usize,
    group: &mut ParticleGroupState,
    delta: f64,
    shape: &ParticleEmitterShape,
    shape_matrix: &[f32; 16],
    world: &[f32; 16],
    rng: &mut ParticleRng,
    birth_budget: &mut usize,
    emit: bool,
    loop_override: Option<bool>,
) -> Result<(), PlaybackError> {
    if group.live > group.capacity
        || group.units.len() < group.live
        || group.units.len() > group.capacity
        || group.capacity != definition.capacity_per_group as usize
    {
        return Err(PlaybackError::InvalidParameters);
    }
    let binding = definition
        .groups
        .get(index)
        .ok_or(PlaybackError::InvalidParameters)?;
    let emitter = definition
        .emitters
        .get(binding.emitter as usize)
        .ok_or(PlaybackError::InvalidParameters)?;
    let parameters = definition
        .parameters
        .get(binding.parameter as usize)
        .ok_or(PlaybackError::InvalidParameters)?;
    if emit {
        let count = usize::try_from(compute_emission_with_loop(
            emitter,
            group.elapsed,
            delta,
            &mut group.emitter_data,
            &mut group.remainder,
            rng,
            loop_override,
        )?)
        .map_err(|_| PlaybackError::InvalidParameters)?;
        let attempts = if definition.settings[1] == 0 {
            count.min((group.capacity - group.live).saturating_add(1))
        } else {
            count
        };
        if attempts > *birth_budget {
            return Err(PlaybackError::InvalidParameters);
        }
        for _ in 0..attempts {
            *birth_budget -= 1;
            if create_particle(definition, index, group, shape, shape_matrix, world, rng)?.is_none()
            {
                break;
            }
        }
    }
    let mut slot = 0;
    while slot < group.live {
        if !update_particle(parameters, &mut group.units[slot], delta, rng)? {
            group.units[slot] = group.units[group.live - 1];
            group.live -= 1;
        }
        // Native increments even after copying the tail over a dead slot.
        slot += 1;
    }
    Ok(())
}

impl ParticleRuntime {
    /// Full native CPU drain, with emitter-indexed resources and one shared DLL
    /// visual RNG. Rendering and game-wrapper admission remain separate gates.
    pub fn drain_simulated(
        &mut self,
        world: [f32; 16],
        shapes: &[ParticleEmitterShape],
        shape_matrices: &[[f32; 16]],
        rng: &mut ParticleRng,
        birth_budget: usize,
    ) -> Result<bool, PlaybackError> {
        self.drain_simulated_with_emission(world, shapes, shape_matrices, rng, birth_budget, true)
    }

    pub fn drain_simulated_with_emission(
        &mut self,
        world: [f32; 16],
        shapes: &[ParticleEmitterShape],
        shape_matrices: &[[f32; 16]],
        rng: &mut ParticleRng,
        birth_budget: usize,
        emit: bool,
    ) -> Result<bool, PlaybackError> {
        self.drain_simulated_with_loop_override(
            world,
            shapes,
            shape_matrices,
            rng,
            birth_budget,
            emit,
            None,
        )
    }

    pub(super) fn drain_simulated_with_loop_override(
        &mut self,
        world: [f32; 16],
        shapes: &[ParticleEmitterShape],
        shape_matrices: &[[f32; 16]],
        rng: &mut ParticleRng,
        mut birth_budget: usize,
        emit: bool,
        first_emitter_loop: Option<bool>,
    ) -> Result<bool, PlaybackError> {
        self.drain_with(world, |definition, index, group, delta| {
            let emitter = definition.groups[index].emitter as usize;
            simulate_group_with_emission(
                definition,
                index,
                group,
                delta,
                shapes
                    .get(emitter)
                    .ok_or(PlaybackError::InvalidParameters)?,
                shape_matrices
                    .get(emitter)
                    .ok_or(PlaybackError::InvalidParameters)?,
                &world,
                rng,
                &mut birth_budget,
                emit,
                if emitter == 0 {
                    first_emitter_loop
                } else {
                    None
                },
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    const IDENTITY: [f32; 16] = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];

    fn definition() -> ParticleFile {
        let mut bytes = b"sgpar\0".to_vec();
        for word in [0x10001, 3, 1, 0, 1f32.to_bits(), 1, 1, 1] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.resize(38 + 21560 + 32008 + 76, 0);
        let mut file = ParticleFile::read(&bytes).unwrap();
        let parameter = &mut file.parameters[0];
        parameter.header[0] = u32::MAX;
        parameter.header[3] = u32::MAX;
        parameter.settings[4] = 2;
        parameter.settings[5] = 2;
        parameter.settings[9] = 1;
        parameter.settings[10] = 8;
        for (curve, values) in parameter.curves.iter_mut().zip([
            [2., f32::NAN, f32::NAN],
            [1., f32::NAN, f32::NAN],
            [1.5, f32::NAN, f32::NAN],
            [256.75, -1.75, 511.9],
        ]) {
            for (axis, value) in values.into_iter().enumerate() {
                for sample in &mut curve.samples[axis] {
                    *sample = [0, value.to_bits(), u32::MAX];
                }
            }
        }
        let emitter = &mut file.emitters[0];
        emitter.settings = [1f32.to_bits(), 0, 1, 0];
        for (curve, values) in emitter.curves.iter_mut().zip([
            [0f32; 3],
            [0.; 3],
            [0.; 3],
            [100.; 3],
            [f32::NAN; 3],
            [f32::NAN; 3],
        ]) {
            for (axis, value) in values.into_iter().enumerate() {
                for sample in &mut curve.samples[axis] {
                    *sample = [0, value.to_bits(), u32::MAX];
                }
            }
        }
        file
    }

    fn unit(lifetime: f32) -> [u32; 22] {
        let mut unit = [0; 22];
        for word in [1, 10, 11, 12, 21] {
            unit[word] = u32::MAX;
        }
        unit[0] = 1;
        unit[4] = lifetime.to_bits();
        unit[16] = 4f32.to_bits();
        unit[19] = 3f32.to_bits();
        unit[20] = u32::MAX;
        unit
    }

    fn age(unit: &[u32; 22]) -> f64 {
        f64::from_bits(u64::from(unit[2]) | (u64::from(unit[3]) << 32))
    }

    #[test]
    fn particle_death_compares_extended_age_and_clamps_the_last_atlas_frame() {
        let file = definition();
        let mut unit = unit(1.);
        let old = 1f64.to_bits() - 1;
        unit[2] = old as u32;
        unit[3] = (old >> 32) as u32;
        let mut rng = ParticleRng::new(0);
        assert!(update_particle(&file.parameters[0], &mut unit, 2f64.powi(-54), &mut rng).unwrap());
        assert_eq!(age(&unit), 1.);
        assert_eq!(unit[5], 7);
        assert_eq!(rng.draws(), 1);
        let before = unit;
        assert!(!update_particle(&file.parameters[0], &mut unit, 0., &mut rng).unwrap());
        assert_eq!(unit, before);
        assert_eq!((unit[0], rng.draws()), (1, 1));
    }

    #[test]
    fn particle_forces_use_previous_size_and_flip_the_entire_accumulated_rotation() {
        let mut file = definition();
        file.parameters[0].header[1] = 2f32.to_bits();
        file.parameters[0].header[4] = 1;
        file.parameters[0].header[5] = 1f32.to_bits();
        let mut unit = unit(100.);
        unit[7] = 8f32.to_bits();
        let mut rng = ParticleRng::new(0);
        assert!(update_particle(&file.parameters[0], &mut unit, 0.5, &mut rng).unwrap());
        assert_eq!(&unit[7..10], &[2f32, -1., 0.].map(f32::to_bits));
        assert_eq!(&unit[13..16], &[1f32, -0.25, 0.].map(f32::to_bits));
        assert_eq!(unit[16], 2f32.to_bits());
        assert_eq!(unit[19], (-4.5f32).to_bits());
        assert_eq!(unit[18], 0x7e00ffff);
        file.parameters[0].header[2] = 1000f32.to_bits();
        assert!(update_particle(&file.parameters[0], &mut unit, 0.5, &mut rng).unwrap());
        assert_eq!(unit[19], 3f32.to_bits());
        for word in [1, 10, 11, 12, 21] {
            assert_eq!(unit[word], u32::MAX);
        }
    }

    #[test]
    fn particle_zero_speed_skips_unused_normalization_and_invalid_steps_are_atomic() {
        let mut file = definition();
        file.parameters[0].header[4] = 1;
        file.parameters[0].header[5] = f32::NAN.to_bits();
        let mut unit = unit(100.);
        unit[16] = f32::NAN.to_bits();
        unit[0] = 0;
        let mut rng = ParticleRng::new(7);
        assert!(update_particle(&file.parameters[0], &mut unit, 0.125, &mut rng).unwrap());
        assert_eq!((unit[0], unit[16]), (0, 2f32.to_bits()));
        unit[7] = 1f32.to_bits();
        let before = unit;
        let random = (rng.state(), rng.draws());
        assert!(update_particle(&file.parameters[0], &mut unit, 0.125, &mut rng).is_err());
        assert_eq!(unit, before);
        assert_eq!((rng.state(), rng.draws()), random);
    }

    #[test]
    fn particle_group_copies_but_does_not_update_the_moved_tail() {
        let file = definition();
        let shape = ParticleEmitterShape::new(&file.emitters[0], None).unwrap();
        let mut state = ParticleGroupState {
            capacity: 3,
            elapsed: 0.125,
            emitter_data: [u32::MAX; 10],
            remainder: 0.,
            live: 3,
            units: [0.01, 100., 0.01].map(unit).to_vec(),
        };
        let tail = state.units[2];
        let mut rng = ParticleRng::new(0);
        let mut budget = 0;
        simulate_group(
            &file,
            0,
            &mut state,
            0.125,
            &shape,
            &IDENTITY,
            &IDENTITY,
            &mut rng,
            &mut budget,
        )
        .unwrap();
        assert_eq!((state.live, rng.draws()), (2, 2));
        assert_eq!(state.units[0], tail);
        assert_eq!(state.units[2], tail);
        assert_eq!(age(&state.units[1]), 0.125);
        state.elapsed += 0.125;
        simulate_group(
            &file,
            0,
            &mut state,
            0.125,
            &shape,
            &IDENTITY,
            &IDENTITY,
            &mut rng,
            &mut budget,
        )
        .unwrap();
        assert_eq!((state.live, rng.draws()), (1, 3));
        assert_eq!(state.units[0], state.units[1]);
        assert_eq!(age(&state.units[0]), 0.125);
    }

    #[test]
    fn particle_group_rejects_negative_requests_and_budgets_actual_drop_attempts() {
        let mut file = definition();
        let mut state = ParticleGroupState {
            capacity: 3,
            elapsed: 0.125,
            emitter_data: [0; 10],
            remainder: 0.,
            live: 0,
            units: vec![[0; 22]; 3],
        };
        let mut rng = ParticleRng::new(0);
        for (rate, budget, succeeds) in [(-8f32, 16, false), (160., 4, true)] {
            for axis in 0..2 {
                for sample in &mut file.emitters[0].curves[2].samples[axis] {
                    sample[1] = rate.to_bits();
                }
            }
            let shape = ParticleEmitterShape::new(&file.emitters[0], None).unwrap();
            let mut remaining = budget;
            let result = simulate_group(
                &file,
                0,
                &mut state,
                0.125,
                &shape,
                &IDENTITY,
                &IDENTITY,
                &mut rng,
                &mut remaining,
            );
            assert_eq!(result.is_ok(), succeeds);
            if succeeds {
                assert_eq!((state.live, remaining), (3, 0));
                assert!(state.units.iter().all(|u| age(u) == 0.125));
            } else {
                assert_eq!((state.live, rng.draws(), remaining), (0, 1, budget));
                assert_eq!(state.units, vec![[0; 22]; 3]);
            }
        }
    }

    #[test]
    fn particle_simulated_drain_latches_budget_errors_until_reset() {
        let mut file = definition();
        for axis in 0..2 {
            for sample in &mut file.emitters[0].curves[2].samples[axis] {
                sample[1] = 8f32.to_bits();
            }
        }
        let shapes = [ParticleEmitterShape::new(&file.emitters[0], None).unwrap()];
        let mut runtime = ParticleRuntime::new(Rc::new(file)).unwrap();
        let mut rng = ParticleRng::new(0);
        runtime.update_frame(0., 1., 1.).unwrap();
        runtime.update_frame(0., 0.125, 1.).unwrap();
        assert_eq!(
            runtime.drain_simulated(IDENTITY, &shapes, &[IDENTITY], &mut rng, 0),
            Err(PlaybackError::InvalidParameters)
        );
        let state = (rng.state(), rng.draws());
        assert!(matches!(
            runtime.prepare_group_draw("effect/a.par", 0, &IDENTITY),
            Err(PlaybackError::InvalidParameters)
        ));
        assert!(
            runtime
                .drain_simulated(IDENTITY, &shapes, &[IDENTITY], &mut rng, 16)
                .is_err()
        );
        assert_eq!((rng.state(), rng.draws()), state);
        runtime.reset();
        runtime.update_frame(0., 1., 1.).unwrap();
        runtime.update_frame(0., 0.125, 1.).unwrap();
        assert!(
            runtime
                .drain_simulated(IDENTITY, &shapes, &[IDENTITY], &mut rng, 1)
                .unwrap()
        );
        assert!(
            !runtime
                .drain_simulated(IDENTITY, &[], &[], &mut rng, 0)
                .unwrap()
        );
        runtime.update_frame(0., 0.125, 1.).unwrap();
        runtime
            .drain_with(IDENTITY, |_, _, state, _| {
                assert_eq!(state.elapsed, 0.25);
                assert_eq!(state.live, 1);
                assert_eq!(age(&state.units[0]), 0.125);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    #[ignore = "requires PAL3_PARTICLE_SIMULATION_ORACLE and PAL3_ASSET_PATH"]
    fn original_particle_physics_and_complete_group_simulation_match() {
        use super::super::particle_shapes::csf_resource_name;
        use common::store_ext::StoreExt2;
        use fileformats::pal3::csf::CsfFile;
        use serde_json::Value;
        use std::collections::HashSet;

        fn words(value: &Value) -> Vec<u32> {
            value
                .as_array()
                .unwrap()
                .iter()
                .map(|w| w.as_u64().unwrap() as u32)
                .collect()
        }
        fn double(value: &Value) -> f64 {
            let words = words(value);
            f64::from_bits(u64::from(words[0]) | (u64::from(words[1]) << 32))
        }
        fn group(value: &Value) -> ParticleGroupState {
            ParticleGroupState {
                capacity: 3,
                elapsed: double(&value["elapsed"]),
                emitter_data: words(&value["data"]).try_into().unwrap(),
                remainder: double(&value["remainder"]),
                live: value["live"].as_u64().unwrap() as usize,
                units: value["units"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| words(v).try_into().unwrap())
                    .collect(),
            }
        }
        let fixture: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTICLE_SIMULATION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let read = |name: &str| {
            vfs.read_to_end(format!("/basedata/basedata/{}", name.replace('\\', "/")))
                .unwrap()
        };
        let mut authored = HashSet::new();
        let mut assets = HashSet::new();
        let mut states = [0; 2];
        for (kind, state_count) in ["units", "groups"].into_iter().zip(&mut states) {
            for case in fixture[kind].as_array().unwrap() {
                let name = case["name"].as_str().unwrap();
                let index = case["group"].as_u64().unwrap() as usize;
                let label = case["label"].as_str().unwrap();
                let mut file = ParticleFile::read(&read(name)).unwrap();
                file.capacity_per_group = 3;
                let parameter = &mut file.parameters[file.groups[index].parameter as usize];
                if !case["header"].is_null() {
                    parameter.header = words(&case["header"]).try_into().unwrap();
                }
                if let Some(settings) = case["settings"].as_object() {
                    for (field, value) in settings {
                        parameter.settings[field.parse::<usize>().unwrap()] =
                            value.as_u64().unwrap() as u32;
                    }
                }
                if let Some(curves) = case["curves"].as_object() {
                    for (number, samples) in curves {
                        parameter.curves[number.parse::<usize>().unwrap()].samples =
                            std::array::from_fn(|axis| {
                                std::array::from_fn(|i| {
                                    words(&samples[axis][i]).try_into().unwrap()
                                })
                            });
                    }
                }
                let emitter = &mut file.emitters[file.groups[index].emitter as usize];
                if case["no_births"] == true {
                    for axis in 0..2 {
                        for sample in &mut emitter.curves[2].samples[axis] {
                            sample[1] = 0;
                        }
                    }
                }
                let csf = csf_resource_name(name, emitter)
                    .unwrap()
                    .map(|name| Rc::new(CsfFile::read(&read(&name)).unwrap()));
                let shape = ParticleEmitterShape::new(emitter, csf).unwrap();
                let matrix = |field: &str| -> [f32; 16] {
                    words(&case[field])
                        .into_iter()
                        .map(f32::from_bits)
                        .collect::<Vec<_>>()
                        .try_into()
                        .unwrap()
                };
                if label == "authored" && kind == "groups" {
                    authored.insert((name, index));
                    assets.insert(name);
                }
                for trace in case["traces"].as_array().unwrap() {
                    let mut rng = ParticleRng::new(trace["seed"].as_u64().unwrap() as u32);
                    let mut unit = [0; 22];
                    let mut state = if kind == "groups" {
                        group(&trace["initial"])
                    } else {
                        unit = words(&trace["initial"]).try_into().unwrap();
                        ParticleGroupState {
                            capacity: 0,
                            elapsed: 0.,
                            emitter_data: [0; 10],
                            remainder: 0.,
                            live: 0,
                            units: Vec::new(),
                        }
                    };
                    for (step, record) in trace["records"].as_array().unwrap().iter().enumerate() {
                        let context = format!("{kind} {name} group{index} {label} step{step}");
                        let delta = f64::from_bits(record["delta"].as_u64().unwrap());
                        if kind == "units" {
                            let alive = update_particle(
                                &file.parameters[file.groups[index].parameter as usize],
                                &mut unit,
                                delta,
                                &mut rng,
                            )
                            .unwrap_or_else(|e| panic!("{context}: {e:?}"));
                            assert_eq!(
                                u64::from(alive),
                                record["alive"].as_u64().unwrap(),
                                "{context}"
                            );
                            for (word, expected) in words(&record["unit"]).into_iter().enumerate() {
                                assert_eq!(unit[word], expected, "{context} word{word}");
                            }
                        } else {
                            state.elapsed = X87::from(delta).add(X87::from(state.elapsed)).store();
                            simulate_group(
                                &file,
                                index,
                                &mut state,
                                delta,
                                &shape,
                                &matrix("shape"),
                                &matrix("world"),
                                &mut rng,
                                &mut 4096,
                            )
                            .unwrap_or_else(|e| panic!("{context}: {e:?}"));
                            let expected = group(&record["group"]);
                            assert_eq!(
                                state.elapsed.to_bits(),
                                expected.elapsed.to_bits(),
                                "{context}"
                            );
                            assert_eq!(state.emitter_data, expected.emitter_data, "{context}");
                            assert_eq!(
                                state.remainder.to_bits(),
                                expected.remainder.to_bits(),
                                "{context}"
                            );
                            assert_eq!(state.live, expected.live, "{context}");
                            for (slot, (unit, expected)) in
                                state.units.iter().zip(&expected.units).enumerate()
                            {
                                for word in 0..22 {
                                    assert_eq!(
                                        unit[word], expected[word],
                                        "{context} slot{slot} word{word}"
                                    );
                                }
                            }
                        }
                        assert_eq!(
                            rng.state(),
                            record["state"].as_u64().unwrap() as u32,
                            "{context}"
                        );
                        assert_eq!(
                            rng.draws(),
                            record["draws"].as_u64().unwrap() as u32,
                            "{context}"
                        );
                        *state_count += 1;
                    }
                }
            }
        }
        assert_eq!((assets.len(), authored.len()), (57, 70));
        assert_eq!(states, [1852, 992]);
        println!(
            "native particle simulation: {} unit states, {} full group states",
            states[0], states[1]
        );
    }
}
