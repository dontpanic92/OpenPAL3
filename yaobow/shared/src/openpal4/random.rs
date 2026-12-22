use std::{
    cell::{Cell, RefCell, RefMut},
    time::{SystemTime, UNIX_EPOCH},
};

use radiance::math::Vec3;

pub(crate) fn next_effect_rand(seed: &mut u32) -> u32 {
    *seed = seed.wrapping_mul(214_013).wrapping_add(2_531_011);
    (*seed >> 16) & 0x7fff
}

pub(super) struct EftBiasRandom(Cell<u32>);

impl EftBiasRandom {
    pub(super) fn new() -> Self {
        Self(Cell::new(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as u32,
        ))
    }

    pub(super) fn offset(&self, base: f32, bias: f32) -> f32 {
        let state = self.0.get().wrapping_mul(0x472e396d).wrapping_add(12345);
        self.0.set(state);
        let unit = f64::from(state & 0xffff) / 65536.0;
        let bias = f64::from(bias);
        (f64::from(base) + (unit * (bias * 2.0) - bias)) as f32
    }

    #[cfg(test)]
    pub(super) fn seeded(seed: u32) -> Self {
        Self(Cell::new(seed))
    }
}

#[cfg(windows)]
pub(crate) fn multimedia_ticks() -> u32 {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn timeGetTime() -> u32;
    }
    unsafe { timeGetTime() }
}

#[cfg(not(windows))]
pub(crate) fn multimedia_ticks() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u32
}

pub(crate) struct Pal4CrtRandom {
    state: RefCell<u32>,
    fixed_seed: Cell<Option<u32>>,
    #[cfg(test)]
    fixed_ticks: Cell<Option<u32>>,
}

impl Pal4CrtRandom {
    pub(crate) fn new() -> Self {
        Self {
            state: RefCell::new(1),
            fixed_seed: Cell::new(None),
            #[cfg(test)]
            fixed_ticks: Cell::new(None),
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
        self.reseed_from_seconds();
    }

    pub(crate) fn reseed_from_seconds(&self) {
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

    pub(crate) fn tick_seeded_range(&self, min: f32, max: f32) -> f32 {
        let fixed_ticks = self.fixed_seed.get();
        #[cfg(test)]
        let fixed_ticks = self.fixed_ticks.get().or(fixed_ticks);
        let ticks = fixed_ticks.unwrap_or_else(multimedia_ticks);
        let mut state = self.state();
        if ticks != 0 {
            // Native passes ticks through f32, truncates to i64, then seeds from the low word.
            *state = (ticks as f32 as u64) as u32;
        }
        let sample = next_effect_rand(&mut state) as f64 * (1.0 / 32767.0);
        (sample * (max as f64 - min as f64) + min as f64) as f32
    }

    #[cfg(test)]
    pub(super) fn set_ticks_override(&self, ticks: u32) {
        self.fixed_ticks.set(Some(ticks));
    }

    pub(crate) fn player_position_candidate(&self, base: Vec3, min: f32, max: f32) -> Vec3 {
        const RAND_UNIT: f64 = 1. / 32767.;
        let mut state = self.state();
        let [x, y, z] = std::array::from_fn(|_| {
            (next_effect_rand(&mut state) as f64 * RAND_UNIT * 2. - 1.) as f32
        });
        let distance = next_effect_rand(&mut state) as f64 * RAND_UNIT * (max as f64 - min as f64)
            + min as f64;
        // Native stores Y/Z displacements before adding them to the position.
        Vec3::new(
            (base.x as f64 + x as f64 * distance) as f32,
            base.y + (y as f64 * distance) as f32,
            base.z + (z as f64 * distance) as f32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_script_context_keeps_older_draws_after_intervening_world_updates() {
        use crate::scripting::angelscript::{
            GlobalFunctionState, ScriptFunction, ScriptGlobalContext, ScriptGlobalFunction,
            ScriptModule, ScriptVm,
        };
        use std::{cell::RefCell, rc::Rc};

        let rng = Rc::new(Pal4CrtRandom::new());
        rng.set_seed_override(Some(0));
        *rng.state() = 1;
        let mut globals = ScriptGlobalContext::<(Rc<Pal4CrtRandom>, Vec<(String, i32)>)>::new();
        let rand = -(globals.functions().len() as i32) - 1;
        globals.register_function(ScriptGlobalFunction::new(
            "roll",
            Box::new(|_, vm| {
                let name = vm.current_function_name().unwrap();
                let (rng, seen) = vm.vm_context_mut();
                seen.push((name, rng.script_integer(0, 100)));
                GlobalFunctionState::Completed
            }),
        ));
        let function = |name, count| {
            let mut code = Vec::new();
            for _ in 0..count {
                code.extend([97, 0, 0, 0]);
                code.extend(rand.to_le_bytes());
            }
            code.extend([13, 0, 0, 0, 0, 0]);
            ScriptFunction::test_function(name, code)
        };
        let module = Rc::new(RefCell::new(ScriptModule::test_module(vec![
            function("story", 2),
            function("gob_task", 1),
        ])));
        let mut vm = ScriptVm::new(
            Rc::new(RefCell::new(globals)),
            module.clone(),
            0,
            (rng.clone(), Vec::new()),
        );

        vm.execute_script_tick(0.1);
        rng.tick_seeded_range(0., 0.);
        assert!(vm.start_task_script(module.clone(), "gob_task"));
        vm.execute_script_tick(0.1);
        rng.tick_seeded_range(0., 0.);
        vm.execute_script_tick(0.1);
        rng.tick_seeded_range(0., 0.);
        assert!(vm.start_task_script(module, "gob_task"));
        vm.execute_script_tick(0.1);
        assert_eq!(
            vm.vm_context().1,
            [
                ("story".into(), 41),
                ("gob_task".into(), 34),
                ("story".into(), 24)
            ]
        );
        assert_eq!(*rng.state(), 0x3d6c_1037);
    }

    #[test]
    fn player_position_matches_native_bits_and_advances_script_stream() {
        for (min, max, expected) in [
            (30., 10., [0xc0729911, 0x41ae10b5, 0x41ac2870]),
            (10., 10., [0x3ccd0140, 0x41aa2c74, 0x41beedbe]),
        ] {
            let rng = Pal4CrtRandom::new();
            let p = rng.player_position_candidate(Vec3::new(10., 20., 30.), min, max);
            assert_eq!([p.x, p.y, p.z].map(f32::to_bits), expected);
            assert_eq!(*rng.state(), 0xe7847115);
            assert_eq!(rng.script_integer(0, 1000), 169);
        }
    }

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
    fn task_wait_reseeds_the_script_stream_even_for_fixed_bounds() {
        let rng = Pal4CrtRandom::new();
        rng.set_seed_override(Some(16_777_217));
        assert_eq!(rng.tick_seeded_range(90.0, 90.0), 90.0);
        assert_eq!(*rng.state(), 0xfd26_9ec3);
        assert_eq!(rng.script_integer(0, 100), 23);

        rng.set_seed_override(Some(0));
        *rng.state() = 0x1234_5678;
        assert_eq!(rng.tick_seeded_range(15.0, 40.0).to_bits(), 0x41c9_1cb2);
        assert_eq!(rng.script_integer(0, 100), 59);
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
