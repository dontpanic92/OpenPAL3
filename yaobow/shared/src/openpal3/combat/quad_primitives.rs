use std::rc::Rc;

use fileformats::pal3::effect::EffectTrack;

use super::{
    effect_playback::PlaybackError,
    native_integer,
    quad_draw::{self, QuadSubmission},
    quad_geometry::{QuadTemplate, axis_angle_matrix, quad_vertices},
    quad_timeline::QuadEvent,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct QuadPrimitive {
    draw_index: usize,
    active: bool,
    /// Native byte +5, preserved without guessing its draw semantics.
    pub flags: u8,
    pub frame: u8,
    pub repetitions: u8,
    pub frame_rate: f32,
    pub frame_position: f32,
    pub center: [f32; 3],
    pub half_extents: [f32; 2],
    pub orbit_offset: [f32; 3],
    pub rotation: [f32; 3],
    pub color_channels: [f32; 4],
    pub color: u32,
}

/// Native cached geometry; its coordinate space depends on the draw path.
#[derive(Clone, Copy, Debug)]
pub struct QuadDraw {
    pub primitive_slot: usize,
    pub vertices: [[f32; 3]; 4],
    pub uv_rect: [f32; 4],
    pub color: u32,
}

/// Native primitive allocation, animation and deformation, not a renderer.
pub struct QuadPrimitives {
    template: Rc<QuadTemplate>,
    seed: QuadPrimitive,
    // Allocate slot storage on demand, not from an unchecked authored capacity.
    slots: Vec<QuadPrimitive>,
    draws: Vec<QuadDraw>,
    high_water: usize,
    last: Option<usize>,
}

impl QuadPrimitives {
    pub fn new(template: Rc<QuadTemplate>, origin: [f32; 3]) -> Result<Self, PlaybackError> {
        let seed = make_seed(&template, origin)?;
        Ok(Self {
            template,
            seed,
            slots: Vec::new(),
            draws: Vec::new(),
            high_water: 0,
            last: None,
        })
    }

    pub fn primitive(&self, slot: usize) -> Option<&QuadPrimitive> {
        self.slots.get(slot).filter(|primitive| primitive.active)
    }

    pub fn draws(&self) -> &[QuadDraw] {
        &self.draws
    }

    pub(super) fn texture_name(&self) -> &str {
        &self.template.texture_name
    }

    /// Returns None at capacity, without evicting or changing the copy source.
    pub fn spawn(&mut self) -> Result<Option<usize>, PlaybackError> {
        let slot = self
            .slots
            .iter()
            .position(|primitive| !primitive.active)
            .unwrap_or(self.slots.len());
        if slot >= self.template.capacity as usize {
            return Ok(None);
        }
        let source = self.last.map_or(self.seed, |last| self.slots[last]);
        let vertices = quad_vertices(
            source.center,
            source.half_extents,
            self.template.render_flags[1],
        )?;
        self.draws
            .try_reserve(1)
            .map_err(|_| PlaybackError::AllocationFailed)?;
        if slot == self.slots.len() {
            self.slots
                .try_reserve(1)
                .map_err(|_| PlaybackError::AllocationFailed)?;
        }
        let primitive = QuadPrimitive {
            draw_index: self.draws.len(),
            active: true,
            frame: 0,
            repetitions: 0,
            frame_position: 0.,
            ..source
        };
        if slot == self.slots.len() {
            self.slots.push(primitive);
        } else {
            self.slots[slot] = primitive;
        }
        self.draws.push(QuadDraw {
            primitive_slot: slot,
            vertices,
            uv_rect: [0.; 4],
            color: source.color,
        });
        if slot >= self.high_water {
            self.high_water += 1;
        }
        self.last = Some(slot);
        Ok(Some(slot))
    }

    pub fn remove(&mut self, slot: usize) -> bool {
        let Some(primitive) = self
            .slots
            .get_mut(slot)
            .filter(|primitive| primitive.active)
        else {
            return false;
        };
        primitive.active = false;
        let draw_index = primitive.draw_index;
        self.draws.swap_remove(draw_index);
        if let Some(moved) = self.draws.get(draw_index) {
            self.slots[moved.primitive_slot].draw_index = draw_index;
        }
        // Native removal shrinks this by one, not through all trailing holes.
        if slot + 1 == self.high_water {
            self.high_water -= 1;
        }
        if self.last == Some(slot) {
            self.last = None;
        }
        true
    }

    pub fn clear(&mut self) {
        for primitive in &mut self.slots {
            primitive.active = false;
        }
        self.draws.clear();
        self.high_water = 0;
        self.last = None;
    }

    pub fn reset(&mut self, origin: [f32; 3]) -> Result<(), PlaybackError> {
        let seed = make_seed(&self.template, origin)?;
        self.clear();
        self.seed = seed;
        Ok(())
    }

    /// Consumes QuadTimeline's frame-advance request, before any track callbacks.
    pub fn advance_frames(&mut self, delta: f32, repeat_limit: i32) -> Result<(), PlaybackError> {
        if !delta.is_finite() || delta < 0. {
            return Err(PlaybackError::InvalidClock);
        }
        if delta == 0. {
            return Ok(());
        }
        let position = |primitive: &QuadPrimitive| {
            (f64::from(primitive.frame_rate) * f64::from(delta)
                + f64::from(primitive.frame_position)) as f32
        };
        if self
            .slots
            .iter()
            .filter(|primitive| primitive.active)
            .any(|primitive| !position(primitive).is_finite())
        {
            return Err(PlaybackError::InvalidParameters);
        }
        let count = self.template.frame_count;
        let mut slot = 0;
        while slot < self.high_water {
            let primitive = &mut self.slots[slot];
            if primitive.active {
                let total = position(primitive);
                let frame = native_integer(total);
                if frame >= i32::from(count) {
                    primitive.repetitions = primitive.repetitions.wrapping_add(1);
                    primitive.frame = 0;
                    if i32::from(primitive.repetitions) >= repeat_limit {
                        primitive.repetitions = 0;
                        self.remove(slot);
                        slot += 1;
                        continue;
                    }
                    // Native handles at most one cycle per scan, not modulo.
                    primitive.frame_position = (f64::from(total) - f64::from(count)) as f32;
                } else {
                    primitive.frame_position = total;
                    primitive.frame = frame as u8;
                }
                if primitive.frame >= count {
                    primitive.frame = 0;
                }
                self.draws[primitive.draw_index].uv_rect =
                    self.template.atlas[usize::from(primitive.frame)];
            }
            slot += 1;
        }
        Ok(())
    }

    pub fn apply(&mut self, now: f32, event: QuadEvent<'_>) -> Result<(), PlaybackError> {
        match event {
            QuadEvent::AdvanceFrames {
                delta,
                repeat_limit,
            } => self.advance_frames(delta, repeat_limit),
            QuadEvent::Deform {
                track,
                delta,
                start_time,
                ..
            } => self.deform(track, delta, now, start_time),
            QuadEvent::Spawn { .. } => self.spawn().map(|_| ()),
            QuadEvent::Clear => {
                self.clear();
                Ok(())
            }
        }
    }

    /// World-space effects only; actor-local model-view remains caller-owned.
    pub fn draw_from_camera(
        &mut self,
        camera: &radiance::scene::Camera,
        emit: impl FnMut(QuadSubmission<'_>),
    ) -> Result<(), PlaybackError> {
        self.draw_with(super::quad_projection::native_camera_view(camera)?, emit)
    }

    /// Prepare native vertices and ordered CPU submissions without rendering.
    /// View is the current native model-view stack top, without projection.
    /// Invalid geometry is rejected before changing packets or emitting a batch.
    pub fn draw_with(
        &mut self,
        view: [[f32; 4]; 4],
        mut emit: impl FnMut(QuadSubmission<'_>),
    ) -> Result<(), PlaybackError> {
        if view.iter().flatten().any(|value| !value.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let billboard = self.template.render_flags[1] != 0;
        for draw in &self.draws {
            quad_draw::geometry(&self.slots[draw.primitive_slot], draw, view, billboard)?;
        }
        let material_slot = 2 * usize::from(self.template.render_flags[2] == 0)
            + usize::from(self.template.render_flags[0] == 0);
        for draw in &mut self.draws {
            let geometry =
                quad_draw::geometry(&self.slots[draw.primitive_slot], draw, view, billboard)?;
            draw.vertices = geometry.vertices;
            if !billboard {
                emit(QuadSubmission {
                    material_slot,
                    transform: geometry.transform,
                    quads: std::slice::from_ref(draw),
                });
            }
        }
        if billboard && !self.draws.is_empty() {
            emit(QuadSubmission {
                material_slot,
                transform: quad_draw::IDENTITY,
                quads: &self.draws,
            });
        }
        Ok(())
    }

    /// Delta is already clipped by QuadTimeline; orbit uses absolute phase time.
    pub fn deform(
        &mut self,
        track: &EffectTrack,
        delta: f32,
        now: f32,
        start_time: f32,
    ) -> Result<(), PlaybackError> {
        if !now.is_finite() || !start_time.is_finite() || start_time < 0. || now < start_time {
            return Err(PlaybackError::InvalidClock);
        }
        if !delta.is_finite()
            || [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14, 15, 16, 17, 23]
                .iter()
                .any(|&index| !f32::from_bits(track.words[index]).is_finite())
        {
            return Err(PlaybackError::InvalidParameters);
        }
        let last_only = (track.words[22] >> 16) as u8 != 0;
        let last = self.last;
        let selected = |slot: usize, primitive: &QuadPrimitive| {
            primitive.active && (!last_only || Some(slot) == last)
        };
        if !self
            .slots
            .iter()
            .enumerate()
            .any(|(slot, primitive)| selected(slot, primitive))
        {
            return Ok(());
        }
        let value = |index: usize| f32::from_bits(track.words[index]);
        let angle = ((f64::from(now) - f64::from(start_time)) * f64::from(value(9))) as f32;
        let orbit = orbital_offset([value(5), value(6), value(7)], value(8), angle)?;
        for (slot, primitive) in self.slots.iter().enumerate() {
            if selected(slot, primitive) {
                deformed(*primitive, track, delta, orbit, last_only)?;
            }
        }
        let changes_color = (14..18).any(|index| value(index) != 0.);
        for (slot, primitive) in self.slots.iter_mut().enumerate() {
            if selected(slot, primitive) {
                *primitive = deformed(*primitive, track, delta, orbit, last_only)?;
                if changes_color {
                    self.draws[primitive.draw_index].color = primitive.color;
                }
            }
        }
        Ok(())
    }
}

fn deformed(
    mut primitive: QuadPrimitive,
    track: &EffectTrack,
    delta: f32,
    orbit: [f32; 3],
    last_only: bool,
) -> Result<QuadPrimitive, PlaybackError> {
    let value = |index: usize| f32::from_bits(track.words[index]);
    let add = |current: f32, index| {
        (f64::from(current) + f64::from(delta) * f64::from(value(index))) as f32
    };
    primitive.half_extents[0] = add(primitive.half_extents[0], 0);
    primitive.half_extents[1] = add(primitive.half_extents[1], 23);
    primitive.rotation[0] = add(primitive.rotation[0], 4);
    if value(11) != 0. {
        primitive.rotation[0] = add(primitive.rotation[0], 11);
    }
    primitive.rotation[1] = add(primitive.rotation[1], 10);
    primitive.rotation[2] = add(primitive.rotation[2], 12);
    if (14..18).any(|index| value(index) != 0.) {
        primitive.color = 0;
        for (channel, component) in primitive.color_channels.iter_mut().enumerate() {
            let updated = add(*component, 14 + channel);
            if !updated.is_finite() {
                return Err(PlaybackError::InvalidParameters);
            }
            *component = updated.clamp(0., 255.);
            let integer = if last_only {
                native_integer(*component) as u32
            } else {
                // Native all-particle conversion stores channel+12582912 to f32
                // then takes its low byte, unlike the last-particle FISTP path.
                ((f64::from(*component) + 12_582_912.) as f32).to_bits()
            };
            primitive.color |= (integer & 255) << (24 - 8 * channel);
        }
    }
    primitive.center = std::array::from_fn(|axis| add(primitive.center[axis], 1 + axis));
    primitive.orbit_offset = orbit;
    if primitive
        .half_extents
        .iter()
        .chain(&primitive.rotation)
        .chain(&primitive.center)
        .chain(&primitive.color_channels)
        .any(|value| !value.is_finite())
    {
        return Err(PlaybackError::InvalidParameters);
    }
    Ok(primitive)
}

/// Original GBENGINE Normalize and Rotate store boundaries.
fn orbital_offset(axis: [f32; 3], radius: f32, angle: f32) -> Result<[f32; 3], PlaybackError> {
    if !angle.is_finite() {
        return Err(PlaybackError::InvalidParameters);
    }
    let [x, y, z] = axis.map(f64::from);
    let length = ((x * x + y * y) + z * z).sqrt();
    let axis = if length < f64::from(0.005f32) {
        // Native short axes become +Y, including authored zero axes.
        [0., 1., 0.]
    } else {
        axis.map(|component| (f64::from(component) / length) as f32)
    };
    let matrix = axis_angle_matrix(axis, angle)?.map(|row| row.map(f64::from));
    let radius = f64::from(radius);
    let result = [
        ((matrix[1][0] * 0. + matrix[2][0] * radius) + matrix[0][0] * 0.) as f32,
        ((matrix[0][1] * 0. + matrix[1][1] * 0.) + matrix[2][1] * radius) as f32,
        ((matrix[0][2] * 0. + matrix[1][2] * 0.) + matrix[2][2] * radius) as f32,
    ];
    if result.iter().any(|value| !value.is_finite()) {
        return Err(PlaybackError::InvalidParameters);
    }
    Ok(result)
}

fn make_seed(template: &QuadTemplate, origin: [f32; 3]) -> Result<QuadPrimitive, PlaybackError> {
    let seed = template.seed(origin)?;
    if !template.frame_rate.is_finite() || template.rotation.iter().any(|value| !value.is_finite())
    {
        return Err(PlaybackError::InvalidParameters);
    }
    Ok(QuadPrimitive {
        active: true,
        flags: 1,
        frame_rate: template.frame_rate,
        center: seed.center,
        half_extents: seed.half_extents,
        rotation: template.rotation,
        color_channels: seed.color_channels,
        color: seed.color,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::combat::quad_timeline::{QuadEvent, QuadTimeline};
    use fileformats::pal3::effect::{EffectKind, EffectTemplate};
    use serde_json::{Value, json};

    fn template(properties: [u32; 28]) -> Rc<QuadTemplate> {
        Rc::new(
            QuadTemplate::from_template(&EffectTemplate {
                id: 1,
                kind: EffectKind::Quad,
                name: String::new(),
                audio_prefix: None,
                resource_name: Some("effect\\oracle.tga".into()),
                properties,
            })
            .unwrap(),
        )
    }

    fn pool(capacity: u32, frames: u32, rate: f32) -> QuadPrimitives {
        let mut properties = [0; 28];
        properties[..3].copy_from_slice(&[2, 2, frames]);
        properties[3] = rate.to_bits();
        properties[8] = 2.0f32.to_bits();
        properties[9] = 0x1234abcd;
        properties[10] = capacity;
        QuadPrimitives::new(template(properties), [10., 20., -30.]).unwrap()
    }

    #[test]
    fn compaction_preserves_slot_identity_and_removed_last_does_not_select_an_older_source() {
        let mut pool = pool(4, 4, 1.);
        for slot in 0..4 {
            assert_eq!(pool.spawn(), Ok(Some(slot)));
        }
        pool.slots[2].center = [100.; 3];
        assert!(pool.remove(1));
        assert_eq!(
            pool.draws()
                .iter()
                .map(|draw| draw.primitive_slot)
                .collect::<Vec<_>>(),
            [0, 3, 2]
        );
        assert_eq!(pool.primitive(3).unwrap().draw_index, 1);
        assert!(pool.remove(3));
        assert!(pool.remove(2));
        assert_eq!(pool.high_water, 2);
        assert_eq!(pool.spawn(), Ok(Some(1)));
        assert_eq!(pool.primitive(1).unwrap().center, [10., 20., -30.]);
        assert!(!pool.remove(3));
    }

    #[test]
    fn copying_restarts_animation_but_preserves_the_current_payload() {
        let mut pool = pool(2, 4, 1.);
        pool.spawn().unwrap();
        let original = &mut pool.slots[0];
        original.frame = 3;
        original.repetitions = 19;
        original.frame_position = 3.5;
        original.frame_rate = -3.5;
        original.center = [100.; 3];
        original.rotation = [7., 8., 9.];
        original.flags = 204;
        assert_eq!(pool.spawn(), Ok(Some(1)));
        let copy = pool.primitive(1).unwrap();
        assert_eq!(
            (copy.frame, copy.repetitions, copy.frame_position),
            (0, 0, 0.)
        );
        assert_eq!(copy.frame_rate, -3.5);
        assert_eq!(copy.center, [100.; 3]);
        assert_eq!(copy.rotation, [7., 8., 9.]);
        assert_eq!(copy.flags, 204);
        assert_eq!(pool.draws()[1].uv_rect, [0.; 4]);
        assert_eq!(pool.spawn(), Ok(None));
        assert_eq!(pool.last, Some(1));
    }

    #[test]
    fn frame_rounding_single_cycle_catchup_and_byte_wrap_match_native_rules() {
        let mut pool = pool(1, 4, 4.);
        pool.spawn().unwrap();
        pool.advance_frames(0.125, 256).unwrap();
        assert_eq!(pool.primitive(0).unwrap().frame, 0);
        pool.advance_frames(0.25, 256).unwrap();
        assert_eq!(pool.primitive(0).unwrap().frame, 2);
        pool.advance_frames(10., 256).unwrap();
        let primitive = pool.primitive(0).unwrap();
        assert_eq!(
            (
                primitive.frame,
                primitive.repetitions,
                primitive.frame_position
            ),
            (0, 1, 37.5)
        );
        pool.slots[0].repetitions = 255;
        pool.advance_frames(0.125, 256).unwrap();
        assert_eq!(pool.primitive(0).unwrap().repetitions, 0);
        assert_eq!(pool.primitive(0).unwrap().frame_position, 34.);
    }

    #[test]
    fn huge_capacity_is_lazy_and_invalid_advancement_or_reset_cannot_publish_half_a_change() {
        let mut pool = pool(u32::MAX, 4, 1.);
        assert!(pool.slots.is_empty());
        pool.spawn().unwrap();
        pool.spawn().unwrap();
        let before = snapshot(&pool);
        assert_eq!(
            pool.reset([f32::NAN; 3]),
            Err(PlaybackError::InvalidParameters)
        );
        assert_eq!(
            pool.advance_frames(f32::NAN, 1),
            Err(PlaybackError::InvalidClock)
        );
        assert_eq!(snapshot(&pool), before);
        pool.slots[1].frame_rate = f32::MAX;
        let before = snapshot(&pool);
        assert_eq!(
            pool.advance_frames(f32::MAX, 1),
            Err(PlaybackError::InvalidParameters)
        );
        assert_eq!(snapshot(&pool), before);
    }

    #[test]
    fn missing_last_does_not_modify_older_primitives_and_negative_deltas_are_preserved() {
        let mut pool = pool(2, 4, 1.);
        pool.spawn().unwrap();
        pool.spawn().unwrap();
        pool.remove(1);
        let mut words = [0; 31];
        for (index, value) in [
            (0, -3.0f32),
            (1, 4.),
            (2, -5.),
            (3, 6.),
            (4, 11.),
            (8, 2.75),
            (10, -17.),
            (11, 19.),
            (12, 23.),
            (23, 7.),
        ] {
            words[index] = value.to_bits();
        }
        words[22] = 1 << 16;
        let mut track = EffectTrack { words };
        let before = snapshot(&pool);
        pool.deform(&track, -0.5, 1., 0.).unwrap();
        assert_eq!(snapshot(&pool), before);
        track.words[22] = 0;
        let vertices = pool.draws()[0].vertices;
        pool.deform(&track, -0.5, 1., 0.).unwrap();
        let primitive = pool.primitive(0).unwrap();
        assert_eq!(primitive.half_extents, [3.5, -1.5]);
        assert_eq!(primitive.rotation, [-15., 8.5, -11.5]);
        assert_eq!(primitive.center, [8., 22.5, -33.]);
        assert_eq!(primitive.orbit_offset, [0., 0., 2.75]);
        assert_eq!(pool.draws()[0].vertices, vertices);
    }

    #[test]
    fn color_paths_round_ties_even_and_update_the_draw_color() {
        for last in [0, 1] {
            let mut pool = pool(1, 4, 1.);
            pool.spawn().unwrap();
            pool.slots[0].color_channels = [1.5, 2.5, 127.5, 254.5];
            let mut words = [0; 31];
            words[14] = 1.0f32.to_bits();
            words[22] = last << 16;
            pool.deform(&EffectTrack { words }, 0., 1., 0.).unwrap();
            assert_eq!(pool.primitive(0).unwrap().color, 0x020280fe);
            assert_eq!(pool.draws()[0].color, 0x020280fe);
        }
    }

    #[test]
    fn orbit_uses_phase_elapsed_time_and_native_short_axis_fallback() {
        for (axis, expected) in [
            ([0.0f32, 0., 0.], [0xbf7c4a80, 0, 0xc0244f66]),
            ([0.004, 0., 0.], [0xbf7c4a80, 0, 0xc0244f66]),
            ([0.005, 0., 0.], [0, 0x3f7c4a80, 0xc0244f66]),
            ([1., 2., 3.], [0x3f1cd6d6, 0x4022b440, 0x3f59d7b9]),
            ([0.003, 0.004, 0.], [0xbf49d534, 0x3f175fe5, 0xc0244f65]),
        ] {
            let mut pool = pool(1, 4, 1.);
            pool.spawn().unwrap();
            let mut words = [0; 31];
            words[5..8].copy_from_slice(&axis.map(f32::to_bits));
            words[8] = 2.75f32.to_bits();
            words[9] = 67.0f32.to_bits();
            let track = EffectTrack { words };
            for delta in [0., -0.25, 0.5] {
                pool.deform(&track, delta, 5., 2.).unwrap();
                assert_eq!(
                    pool.primitive(0).unwrap().orbit_offset.map(f32::to_bits),
                    expected
                );
            }
        }
    }

    #[test]
    fn invalid_or_overflowing_deformation_cannot_update_only_some_primitives() {
        let mut pool = pool(2, 4, 1.);
        pool.spawn().unwrap();
        pool.spawn().unwrap();
        pool.slots[1].half_extents[0] = f32::MAX;
        let mut words = [0; 31];
        words[0] = 1.0f32.to_bits();
        words[13] = f32::NAN.to_bits(); // Unused serialized payload stays opaque.
        let mut track = EffectTrack { words };
        let before = snapshot(&pool);
        assert_eq!(
            pool.deform(&track, f32::MAX, 1., 0.),
            Err(PlaybackError::InvalidParameters)
        );
        assert_eq!(snapshot(&pool), before);
        track.words[5] = f32::NAN.to_bits();
        assert_eq!(
            pool.deform(&track, 0.125, 1., 0.),
            Err(PlaybackError::InvalidParameters)
        );
        assert_eq!(
            pool.deform(&track, 0.125, 0., 1.),
            Err(PlaybackError::InvalidClock)
        );
        assert_eq!(snapshot(&pool), before);
    }

    #[test]
    fn billboards_batch_camera_space_vertices_and_keep_uv_color_and_dense_order() {
        let mut pool = pool(3, 4, 1.);
        Rc::get_mut(&mut pool.template).unwrap().render_flags = [255, 2, 204];
        for _ in 0..3 {
            pool.spawn().unwrap();
        }
        pool.remove(1);
        pool.advance_frames(0.25, 256).unwrap();
        pool.slots[0].orbit_offset = [4., 5., 6.];
        pool.slots[0].rotation = [0., 90., 90.];
        let primitive = words(&pool.slots[0]);
        let uv = pool.draws[0].uv_rect;
        let color = pool.draws[0].color;
        let mut view = quad_draw::IDENTITY;
        view[3][..3].copy_from_slice(&[-5., 7., 9.]);
        let mut calls = 0;
        pool.draw_with(view, |submission| {
            calls += 1;
            assert_eq!(submission.material_slot, 0);
            assert_eq!(submission.transform, quad_draw::IDENTITY);
            assert_eq!(
                submission
                    .quads
                    .iter()
                    .map(|draw| draw.primitive_slot)
                    .collect::<Vec<_>>(),
                [0, 2]
            );
            assert_eq!(
                submission.quads[0].vertices,
                [
                    [7., 30., -15.],
                    [11., 30., -15.],
                    [11., 34., -15.],
                    [7., 34., -15.],
                ]
            );
            assert_eq!(submission.quads[0].uv_rect, uv);
            assert_eq!(submission.quads[0].color, color);
        })
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(words(&pool.slots[0]), primitive);
        assert_eq!(pool.draws[0].vertices[0], [7., 30., -15.]);
        pool.clear();
        pool.draw_with(view, |_| panic!("empty pool submitted geometry"))
            .unwrap();
    }

    #[test]
    fn world_planes_submit_individually_with_native_xyz_rotation_and_rounding() {
        let mut pool = pool(2, 4, 1.);
        pool.spawn().unwrap();
        pool.slots[0].center = [100.125, -200.25, 50.5];
        pool.slots[0].half_extents = [-2.25, 3.75];
        pool.slots[0].orbit_offset = [4.25, 5.5, -6.75];
        pool.slots[0].rotation = [37.25, -63.5, 127.75];
        pool.spawn().unwrap();
        pool.draws[0].vertices[0][1] = 7.;
        let view = [
            [0.8660254, 0.1710101, -0.4698463, 0.],
            [0., 0.9396926, 0.3420201, 0.],
            [0.5, -0.2961981, 0.8137977, 0.],
            [-37.25, 18.5, -120.75, 1.],
        ];
        let mut calls = 0;
        pool.draw_with(view, |submission| {
            assert_eq!(submission.material_slot, 3);
            assert_eq!(submission.quads.len(), 1);
            assert_eq!(submission.quads[0].primitive_slot, calls);
            assert_eq!(
                submission.transform.map(|row| row.map(f32::to_bits)),
                [
                    [0xbf31739f, 0x3f386f16, 0x3cb24cdb, 0],
                    [0xbe284a4f, 0xbe3fe0f5, 0x3f77ebc6, 0],
                    [0x3f33a852, 0x3f2aef8e, 0x3e7e3f9e, 0],
                    [0x42960866, 0xc31f9d58, 0xc348cb83, 0x3f800000],
                ]
            );
            assert_eq!(
                submission.quads[0].vertices,
                [
                    [2.25, if calls == 0 { 7. } else { 0. }, 3.75],
                    [-2.25, 0., 3.75],
                    [-2.25, 0., -3.75],
                    [2.25, 0., -3.75],
                ]
            );
            calls += 1;
        })
        .unwrap();
        assert_eq!(calls, 2);
    }

    #[test]
    fn camera_bridge_applies_view_once_and_rejects_invalid_cameras_before_mutation() {
        use crate::openpal3::combat::camera::CameraPose;
        use radiance::{math::Mat44, scene::Camera};

        let mut camera = Camera::new();
        CameraPose {
            values: [5., 7., 9., 0., 0., 0.],
        }
        .apply(&mut camera)
        .unwrap();
        for billboard in [0, 1] {
            let mut pool = pool(1, 4, 1.);
            Rc::get_mut(&mut pool.template).unwrap().render_flags[1] = billboard;
            pool.spawn().unwrap();
            let mut calls = 0;
            pool.draw_from_camera(&camera, |submission| {
                calls += 1;
                let draw = &submission.quads[0];
                if billboard != 0 {
                    assert_eq!(submission.transform, quad_draw::IDENTITY);
                    assert_eq!(
                        draw.vertices,
                        [
                            [3., 11., -39.],
                            [7., 11., -39.],
                            [7., 15., -39.],
                            [3., 15., -39.]
                        ]
                    );
                } else {
                    let mut expected = quad_draw::IDENTITY;
                    expected[3][..3].copy_from_slice(&[5., 13., -39.]);
                    assert_eq!(submission.transform, expected);
                    assert_eq!(
                        draw.vertices,
                        [[-2., 0., 2.], [2., 0., 2.], [2., 0., -2.], [-2., 0., -2.]]
                    );
                }
            })
            .unwrap();
            assert_eq!(calls, 1);
            let before = snapshot(&pool);
            let original = *camera.transform().matrix();
            let mut invalid = Mat44::new_zero();
            invalid[3][3] = 1.;
            camera.transform_mut().set_matrix(invalid);
            assert_eq!(
                pool.draw_from_camera(&camera, |_| panic!("invalid camera emitted geometry")),
                Err(PlaybackError::InvalidParameters)
            );
            assert_eq!(snapshot(&pool), before);
            camera.transform_mut().set_matrix(original);
        }
    }

    #[test]
    fn invalid_draw_geometry_cannot_mutate_packets_or_emit_partial_submissions() {
        for plane in [0, 1] {
            let mut pool = pool(2, 4, 1.);
            Rc::get_mut(&mut pool.template).unwrap().render_flags[1] = plane;
            pool.spawn().unwrap();
            pool.spawn().unwrap();
            pool.slots[1].center[0] = f32::MAX;
            pool.slots[1].orbit_offset[0] = f32::MAX;
            let before = snapshot(&pool);
            let mut calls = 0;
            assert_eq!(
                pool.draw_with(quad_draw::IDENTITY, |_| calls += 1),
                Err(PlaybackError::InvalidParameters)
            );
            let mut invalid_view = quad_draw::IDENTITY;
            invalid_view[0][0] = f32::NAN;
            assert_eq!(
                pool.draw_with(invalid_view, |_| calls += 1),
                Err(PlaybackError::InvalidParameters)
            );
            assert_eq!(calls, 0);
            assert_eq!(snapshot(&pool), before);
            pool.slots[1].center[0] = 0.;
            pool.slots[1].orbit_offset[0] = 0.;
            pool.slots[0].rotation[0] = f32::MAX;
            let before = snapshot(&pool);
            assert_eq!(
                pool.draw_with(quad_draw::IDENTITY, |_| calls += 1),
                Err(PlaybackError::InvalidParameters)
            );
            assert_eq!(calls, 0);
            assert_eq!(snapshot(&pool), before);
        }
    }

    fn words(primitive: &QuadPrimitive) -> Vec<u32> {
        let mut words = vec![
            primitive.draw_index as u32,
            u32::from(primitive.active)
                | (u32::from(primitive.flags) << 8)
                | (u32::from(primitive.frame) << 16)
                | (u32::from(primitive.repetitions) << 24),
            primitive.frame_rate.to_bits(),
            primitive.frame_position.to_bits(),
        ];
        words.extend(primitive.center.map(f32::to_bits));
        words.extend(primitive.half_extents.map(f32::to_bits));
        words.extend(primitive.orbit_offset.map(f32::to_bits));
        words.extend(primitive.rotation.map(f32::to_bits));
        words.extend(primitive.color_channels.map(f32::to_bits));
        words.push(primitive.color);
        words
    }

    fn draw_packets(draws: &[QuadDraw]) -> Value {
        Value::Array(
            draws
                .iter()
                .map(|draw| {
                    let mut words: Vec<u32> = draw
                        .vertices
                        .iter()
                        .flatten()
                        .map(|value| value.to_bits())
                        .collect();
                    words.extend(draw.uv_rect.map(f32::to_bits));
                    words.push(draw.color);
                    json!({"slot": draw.primitive_slot, "words": words})
                })
                .collect(),
        )
    }

    fn submissions(pool: &mut QuadPrimitives, view: &Value) -> Value {
        let view = std::array::from_fn(|row| {
            std::array::from_fn(|column| {
                f32::from_bits(view[row * 4 + column].as_u64().unwrap() as u32)
            })
        });
        let mut batches = Vec::new();
        pool.draw_with(view, |submission| {
            batches.push(json!({
                "material_slot": submission.material_slot,
                "transform": submission.transform.iter().flatten()
                    .map(|value| value.to_bits()).collect::<Vec<_>>(),
                "quads": draw_packets(submission.quads),
            }))
        })
        .unwrap();
        Value::Array(batches)
    }

    fn snapshot(pool: &QuadPrimitives) -> Value {
        json!({
            "high_water": pool.high_water, "last": pool.last.map_or(-1, |slot| slot as i64),
            "seed": words(&pool.seed),
            "slots": pool.slots.iter().map(words).collect::<Vec<_>>(),
            "draws": draw_packets(&pool.draws),
        })
    }

    fn edit(primitive: &mut QuadPrimitive, fields: &Value) {
        let number = |value: &Value| value.as_u64().unwrap() as u32;
        let float = |value: &Value| f32::from_bits(number(value));
        for (field, value) in fields.as_object().unwrap() {
            match field.as_str() {
                "flag" => primitive.flags = number(value) as u8,
                "animation" => {
                    primitive.frame = number(&value[0]) as u8;
                    primitive.repetitions = number(&value[1]) as u8;
                    primitive.frame_position = float(&value[2]);
                }
                "rate" => primitive.frame_rate = float(value),
                "center" => primitive.center = std::array::from_fn(|i| float(&value[i])),
                "size" => primitive.half_extents = std::array::from_fn(|i| float(&value[i])),
                "orbit" => primitive.orbit_offset = std::array::from_fn(|i| float(&value[i])),
                "rotation" => primitive.rotation = std::array::from_fn(|i| float(&value[i])),
                "channels" => primitive.color_channels = std::array::from_fn(|i| float(&value[i])),
                "color" => primitive.color = number(value),
                _ => panic!("unknown native edit"),
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_PRIMITIVES_ORACLE"]
    fn original_primitive_copies_compaction_frames_repetition_and_draw_buffers_match() {
        let path = std::env::var("PAL3_QUAD_PRIMITIVES_ORACLE").unwrap();
        let native: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        check_primitive_cases(native["cases"].as_array().unwrap());
    }

    fn check_primitive_cases(cases: &[Value]) {
        for (case_index, case) in cases.iter().enumerate() {
            let properties =
                std::array::from_fn(|i| case["properties"][i].as_u64().unwrap() as u32);
            let origin = std::array::from_fn(|i| case["origin"][i].as_f64().unwrap() as f32);
            let mut pool = QuadPrimitives::new(template(properties), origin).unwrap();
            let mut clock = 0.;
            for (frame_index, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
                let action = &frame["action"];
                let returned = match action[0].as_str().unwrap() {
                    "spawn" => json!(pool.spawn().unwrap().is_some()),
                    "remove" => json!(pool.remove(action[1].as_u64().unwrap() as usize)),
                    "tick" => {
                        let now = action[1].as_f64().unwrap() as f32;
                        pool.advance_frames(now - clock, action[2].as_i64().unwrap() as i32)
                            .unwrap();
                        clock = now;
                        Value::Null
                    }
                    "clear" => {
                        pool.clear();
                        Value::Null
                    }
                    "reset" => {
                        pool.reset(std::array::from_fn(|i| {
                            action[1][i].as_f64().unwrap() as f32
                        }))
                        .unwrap();
                        Value::Null
                    }
                    "edit" => {
                        edit(
                            &mut pool.slots[action[1].as_u64().unwrap() as usize],
                            &action[2],
                        );
                        Value::Null
                    }
                    "deform" => {
                        let words = std::array::from_fn(|i| action[1][i].as_u64().unwrap() as u32);
                        pool.deform(
                            &EffectTrack { words },
                            action[2].as_f64().unwrap() as f32,
                            action[3].as_f64().unwrap() as f32,
                            action[4].as_f64().unwrap() as f32,
                        )
                        .unwrap();
                        Value::Null
                    }
                    "draw" => submissions(&mut pool, &action[1]),
                    _ => panic!("unknown native primitive action"),
                };
                assert_eq!(
                    json!({"returned": returned, "state": snapshot(&pool)}),
                    json!({"returned": frame["returned"], "state": frame["state"]}),
                    "native primitive case {case_index}, frame {frame_index}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_COMPOSED_ORACLE"]
    fn original_zero_deformation_tracks_compose_with_primitive_state() {
        let path = std::env::var("PAL3_QUAD_COMPOSED_ORACLE").unwrap();
        let native: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        check_composed_cases(native["cases"].as_array().unwrap());
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_DEFORMATION_ORACLE"]
    fn original_authored_quad_deformation_and_dll_orbit_math_match_full_state() {
        let path = std::env::var("PAL3_QUAD_DEFORMATION_ORACLE").unwrap();
        let native: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        check_primitive_cases(native["leaf_cases"].as_array().unwrap());
        check_composed_cases(native["cases"].as_array().unwrap());
        check_composed_cases(native["authored_cases"].as_array().unwrap());
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_DRAW_ORACLE"]
    fn original_quad_draw_packets_camera_matrices_and_composed_state_match() {
        let path = std::env::var("PAL3_QUAD_DRAW_ORACLE").unwrap();
        let native: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        check_primitive_cases(native["cases"].as_array().unwrap());
        check_composed_cases(native["composed_cases"].as_array().unwrap());
    }

    fn check_composed_cases(cases: &[Value]) {
        for (case_index, case) in cases.iter().enumerate() {
            let properties =
                std::array::from_fn(|i| case["properties"][i].as_u64().unwrap() as u32);
            let mut pool = QuadPrimitives::new(template(properties), [10., 20., -30.]).unwrap();
            let mut timeline = QuadTimeline::new(0.).unwrap();
            for (frame_index, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
                let action = &frame["action"];
                match action[0].as_str().unwrap() {
                    "queue" => {
                        let words = std::array::from_fn(|i| action[1][i].as_u64().unwrap() as u32);
                        let slot = match timeline.queue(&EffectTrack { words }) {
                            Ok(slot) => slot as i64,
                            Err(PlaybackError::QueueFull) => -1,
                            Err(error) => panic!("unexpected admission error: {error:?}"),
                        };
                        assert_eq!(json!(slot), frame["slot"]);
                    }
                    "tick" => {
                        let now = action[1].as_f64().unwrap() as f32;
                        timeline
                            .advance_with(now, |event| pool.apply(now, event).unwrap())
                            .unwrap();
                    }
                    "abort" => timeline.abort(),
                    "reset" => {
                        timeline.reset(|event| assert!(matches!(event, QuadEvent::Clear)));
                        pool.reset([1., 2., 3.]).unwrap();
                    }
                    "draw" => assert_eq!(
                        submissions(&mut pool, &action[1]),
                        frame["submissions"],
                        "native draw case {case_index}, frame {frame_index}"
                    ),
                    _ => panic!("unknown native composed action"),
                }
                assert_eq!(
                    json!({"pool": snapshot(&pool), "ended": timeline.finished()}),
                    frame["state"],
                    "native composed quad case {case_index}, frame {frame_index}"
                );
            }
        }
    }
}
