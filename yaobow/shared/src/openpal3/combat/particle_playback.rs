use std::{collections::BTreeSet, rc::Rc};

use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};

use super::{effect_playback::PlaybackError, quad_geometry::axis_angle_matrix};

#[cfg(not(vita))]
use std::collections::BTreeMap;

#[cfg(not(vita))]
use common::store_ext::StoreExt2;
#[cfg(not(vita))]
use fileformats::pal3::{csf::CsfFile, particle::ParticleFile};
#[cfg(not(vita))]
use radiance::rendering::ClipSpaceQuadDraw;

#[cfg(not(vita))]
use super::{
    particle_draw::{ParticleRenderContext, texture_resource_name},
    particle_runtime::ParticleRuntime,
    particle_shapes::{ParticleEmitterShape, ParticleRng, csf_resource_name},
    quad_material::{QuadRenderContext, QuadTextureResource},
    quad_projection::QuadProjection,
    sparticle::{SParticleAsset, SParticleRuntime},
};

const MAX_TRACKS: usize = 8;
const MIN_SCALE: f32 = 0.001;
const DEFAULT_BIRTH_BUDGET: usize = 4096;

#[cfg(not(vita))]
const IDENTITY: [f32; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

/// Validated native CEffParticle template metadata (`0x4c8a40` / `0x4c8b80`).
#[derive(Clone, Debug)]
pub struct ParticleTemplate {
    pub resource_name: String,
    pub position_offset: [f32; 3],
    pub initial_scale: f32,
}

impl ParticleTemplate {
    pub fn from_template(template: &EffectTemplate) -> Result<Self, PlaybackError> {
        if !matches!(template.kind, EffectKind::Particle | EffectKind::SParticle) {
            return Err(PlaybackError::UnsupportedKind);
        }
        let resource_name = template
            .resource_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .ok_or(PlaybackError::InvalidParameters)?;
        let normalized = normalize_resource_path(resource_name)?;
        let position_offset = [
            f32::from_bits(template.properties[4]),
            f32::from_bits(template.properties[5]),
            f32::from_bits(template.properties[6]),
        ];
        let raw_scale = if template.kind == EffectKind::SParticle {
            1.
        } else {
            f32::from_bits(template.properties[8])
        };
        if position_offset.iter().any(|v| !v.is_finite()) || !raw_scale.is_finite() {
            return Err(PlaybackError::InvalidParameters);
        }
        let initial_scale = if raw_scale > 0. { raw_scale } else { 1. };
        Ok(Self {
            resource_name: normalized,
            position_offset,
            initial_scale,
        })
    }
}

fn normalize_resource_path(path: &str) -> Result<String, PlaybackError> {
    let normalized = path.replace('\\', "/");
    if normalized.is_empty()
        || normalized.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || part.contains(':')
                || part.chars().any(char::is_control)
        })
    {
        return Err(PlaybackError::InvalidParameters);
    }
    Ok(normalized.to_lowercase())
}

/// Validated native CEffParticle task parameters (`0x4c90c0`).
#[derive(Clone, Copy, Debug)]
pub struct ParticleTrack {
    pub delay: f32,
    pub duration: f32,
    pub scale_speed: f32,
    pub velocity: [f32; 3],
    pub orbit_axis: [f32; 3],
    pub orbit_radius: f32,
    pub orbit_speed: f32,
}

impl ParticleTrack {
    fn from_track(track: &EffectTrack, is_simple: bool) -> Result<Self, PlaybackError> {
        let delay = f32::from_bits(track.words[18]);
        let duration = f32::from_bits(track.words[19]);
        let scale_speed = if is_simple {
            0.
        } else {
            f32::from_bits(track.words[0])
        };
        let velocity = [
            f32::from_bits(track.words[1]),
            f32::from_bits(track.words[2]),
            f32::from_bits(track.words[3]),
        ];
        let orbit_axis = [
            f32::from_bits(track.words[5]),
            f32::from_bits(track.words[6]),
            f32::from_bits(track.words[7]),
        ];
        let orbit_radius = f32::from_bits(track.words[8]);
        let orbit_speed = f32::from_bits(track.words[9]);
        if !delay.is_finite()
            || !duration.is_finite()
            || delay < 0.
            || duration < 0.
            || !scale_speed.is_finite()
            || velocity.iter().any(|v| !v.is_finite())
            || orbit_axis.iter().any(|v| !v.is_finite())
            || !orbit_radius.is_finite()
            || !orbit_speed.is_finite()
        {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(Self {
            delay,
            duration,
            scale_speed,
            velocity,
            orbit_axis,
            orbit_radius,
            orbit_speed,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TrackState {
    Waiting,
    Active { start_time: f32 },
    Done,
}

#[derive(Clone, Copy, Debug)]
struct TrackSlot {
    track: ParticleTrack,
    queued_at: f32,
    state: TrackState,
}

/// Preloaded `.par` definition, emitter shapes (including any `.csf`), and
/// required particle texture paths.
#[cfg(not(vita))]
pub struct ParticleAsset {
    pub par_path: String,
    pub definition: Rc<ParticleFile>,
    pub shapes: Vec<ParticleEmitterShape>,
    pub shape_matrices: Vec<[f32; 16]>,
    pub texture_names: Vec<String>,
}

#[cfg(not(vita))]
impl ParticleAsset {
    pub fn load(vfs: &mini_fs::MiniFs, par_path: &str) -> std::io::Result<Self> {
        let normalized = normalize_resource_path(par_path).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("invalid particle path: {par_path}"),
            )
        })?;
        let read = |path: &str| {
            let full_path = format!("/basedata/basedata/{path}");
            vfs.read_to_end(&full_path)
                .map_err(|error| std::io::Error::new(error.kind(), format!("{full_path}: {error}")))
        };
        let bytes = read(&normalized)?;
        let definition = Rc::new(ParticleFile::read(&bytes).map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("invalid particle file {normalized}: {error}"),
            )
        })?);
        let mut shapes = Vec::with_capacity(definition.emitters.len());
        for emitter in &definition.emitters {
            let csf = match csf_resource_name(&normalized, emitter).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("invalid CSF resource name in {normalized}"),
                )
            })? {
                Some(csf_path) => {
                    let (csf_bytes, resolved_path) = match read(&csf_path) {
                        Ok(bytes) => (bytes, csf_path),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            let Some(name) = csf_path.strip_prefix("effect/gbparticle/csf/") else {
                                return Err(error);
                            };
                            // PAL3A ships some particle emitter shapes in the shared CSF directory.
                            let shared_path = format!("effect/csf/{name}");
                            (read(&shared_path)?, shared_path)
                        }
                        Err(error) => return Err(error),
                    };
                    Some(Rc::new(CsfFile::read(&csf_bytes).map_err(|error| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("invalid CSF file {resolved_path}: {error}"),
                        )
                    })?))
                }
                None => None,
            };
            let shape = ParticleEmitterShape::new(emitter, csf).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("invalid emitter shape in {normalized}"),
                )
            })?;
            shapes.push(shape);
        }
        let shape_matrices = vec![IDENTITY; shapes.len()];
        let mut texture_set = BTreeSet::new();
        for parameters in &definition.parameters {
            if let Some(name) = texture_resource_name(&normalized, parameters).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("invalid particle texture name in {normalized}"),
                )
            })? {
                texture_set.insert(name);
            }
        }
        Ok(Self {
            par_path: normalized,
            definition,
            shapes,
            shape_matrices,
            texture_names: texture_set.into_iter().collect(),
        })
    }

    pub fn from_definition(
        par_path: &str,
        definition: Rc<ParticleFile>,
        shapes: Vec<ParticleEmitterShape>,
    ) -> Result<Self, PlaybackError> {
        let normalized = normalize_resource_path(par_path)?;
        if shapes.len() != definition.emitters.len() {
            return Err(PlaybackError::InvalidParameters);
        }
        let shape_matrices = vec![IDENTITY; shapes.len()];
        let mut texture_set = BTreeSet::new();
        for parameters in &definition.parameters {
            if let Some(name) = texture_resource_name(&normalized, parameters)? {
                texture_set.insert(name);
            }
        }
        Ok(Self {
            par_path: normalized,
            definition,
            shapes,
            shape_matrices,
            texture_names: texture_set.into_iter().collect(),
        })
    }
}

/// Native `CEffParticle` (`0x4c88d0`) timeline, emitter transform, and optional
/// `ParticleRuntime` simulation state.
pub struct ParticlePlayback {
    template: Rc<ParticleTemplate>,
    is_simple: bool,
    #[cfg(not(vita))]
    simple_rotation: [[f32; 4]; 4],
    tracks: Vec<TrackSlot>,
    clock: f32,
    base_pos: [f32; 3],
    offset: [f32; 3],
    scale: f32,
    emission_active: bool,
    #[cfg(not(vita))]
    asset: Option<Rc<ParticleAsset>>,
    #[cfg(not(vita))]
    runtime: Option<ParticleRuntime>,
    #[cfg(not(vita))]
    first_emitter_loop: Option<bool>,
    #[cfg(not(vita))]
    simple: Option<SParticleRuntime>,
}

impl ParticlePlayback {
    pub fn new(
        template: &EffectTemplate,
        tracks: &[EffectTrack],
        origin: [f32; 3],
        clock: f32,
    ) -> Result<Self, PlaybackError> {
        if !clock.is_finite() || origin.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        if tracks.len() > MAX_TRACKS {
            return Err(PlaybackError::InvalidParameters);
        }
        let is_simple = template.kind == EffectKind::SParticle;
        #[cfg(not(vita))]
        let simple_rotation = if is_simple {
            let [x, y, z] = [12, 7, 13].map(|index| f32::from_bits(template.properties[index]));
            let x = axis_angle_matrix([1., 0., 0.], x)?;
            let y = axis_angle_matrix([0., 1., 0.], y)?;
            let z = axis_angle_matrix([0., 0., 1.], z)?;
            super::quad_draw::multiply_matrices(super::quad_draw::multiply_matrices(x, y), z)
        } else {
            super::quad_draw::IDENTITY
        };
        let template = Rc::new(ParticleTemplate::from_template(template)?);
        let parsed = parse_tracks(tracks, clock, is_simple)?;
        let base_pos = add3(origin, template.position_offset);
        if base_pos.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(Self {
            scale: template.initial_scale,
            template,
            is_simple,
            #[cfg(not(vita))]
            simple_rotation,
            tracks: parsed,
            clock,
            base_pos,
            offset: [0.; 3],
            emission_active: false,
            #[cfg(not(vita))]
            asset: None,
            #[cfg(not(vita))]
            runtime: None,
            #[cfg(not(vita))]
            first_emitter_loop: None,
            #[cfg(not(vita))]
            simple: None,
        })
    }

    pub fn resource_name(&self) -> &str {
        &self.template.resource_name
    }

    #[cfg(not(vita))]
    pub(super) fn is_simple(&self) -> bool {
        self.is_simple
    }

    pub fn position(&self) -> [f32; 3] {
        add3(self.base_pos, self.offset)
    }

    #[cfg(not(vita))]
    pub(super) fn set_origin(&mut self, origin: [f32; 3]) {
        if origin.iter().all(|value| value.is_finite()) {
            self.base_pos = add3(origin, self.template.position_offset);
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn emission_active(&self) -> bool {
        self.emission_active
    }

    #[cfg(not(vita))]
    pub(super) fn stop_first_emitter_loop(&mut self) {
        self.first_emitter_loop = Some(false);
    }

    #[cfg(not(vita))]
    pub(super) fn first_group_has_particles(&self) -> bool {
        self.runtime
            .as_ref()
            .is_some_and(|runtime| runtime.group_has_particles(0))
    }

    #[cfg(not(vita))]
    pub fn attach_asset(&mut self, asset: Rc<ParticleAsset>) -> Result<(), PlaybackError> {
        let runtime = ParticleRuntime::new(asset.definition.clone())?;
        self.asset = Some(asset);
        self.runtime = Some(runtime);
        Ok(())
    }

    #[cfg(not(vita))]
    pub(super) fn attach_sparticle(&mut self, asset: Rc<SParticleAsset>) {
        if self.simple.is_none() {
            self.simple = Some(SParticleRuntime::new(asset));
        }
    }

    pub fn reset(&mut self, tracks: &[EffectTrack], origin: [f32; 3]) -> Result<(), PlaybackError> {
        if origin.iter().any(|v| !v.is_finite()) || tracks.len() > MAX_TRACKS {
            return Err(PlaybackError::InvalidParameters);
        }
        let base_pos = add3(origin, self.template.position_offset);
        if base_pos.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        self.tracks = parse_tracks(tracks, self.clock, self.is_simple)?;
        self.base_pos = base_pos;
        self.offset = [0.; 3];
        self.scale = self.template.initial_scale;
        self.emission_active = false;
        #[cfg(not(vita))]
        if let Some(runtime) = &mut self.runtime {
            runtime.reset();
        }
        #[cfg(not(vita))]
        if let Some(runtime) = &mut self.simple {
            runtime.reset();
        }
        Ok(())
    }

    pub fn advance_to(
        &mut self,
        now: f32,
        #[cfg(not(vita))] rng: &mut ParticleRng,
    ) -> Result<bool, PlaybackError> {
        if !now.is_finite() || now < self.clock {
            return Err(PlaybackError::InvalidClock);
        }
        let prev = self.clock;
        let dt = now - prev;
        self.clock = now;

        #[cfg(not(vita))]
        let mut simple_transition = None;
        #[cfg(not(vita))]
        if dt > 0.
            && self.emission_active
            && let Some(runtime) = &mut self.simple
        {
            runtime.step(dt, rng);
        }
        if dt > 0. {
            let mut any_incomplete = false;
            for slot in &mut self.tracks {
                match slot.state {
                    TrackState::Done => {}
                    TrackState::Waiting => {
                        if now - slot.queued_at >= slot.track.delay {
                            slot.state = TrackState::Active { start_time: now };
                            self.emission_active = true;
                            #[cfg(not(vita))]
                            if self.is_simple {
                                simple_transition = Some(true);
                            }
                            apply_track_step(
                                &slot.track,
                                dt,
                                0.,
                                &mut self.scale,
                                &mut self.base_pos,
                                &mut self.offset,
                            )?;
                            if slot.track.duration <= 0. {
                                slot.state = TrackState::Done;
                                #[cfg(not(vita))]
                                if self.is_simple {
                                    simple_transition = Some(false);
                                }
                            } else {
                                any_incomplete = true;
                            }
                        } else {
                            any_incomplete = true;
                        }
                    }
                    TrackState::Active { start_time } => {
                        let elapsed = now - start_time;
                        apply_track_step(
                            &slot.track,
                            dt,
                            elapsed,
                            &mut self.scale,
                            &mut self.base_pos,
                            &mut self.offset,
                        )?;
                        if elapsed >= slot.track.duration {
                            slot.state = TrackState::Done;
                            #[cfg(not(vita))]
                            if self.is_simple {
                                simple_transition = Some(false);
                            }
                        } else {
                            any_incomplete = true;
                        }
                    }
                }
            }
            if !any_incomplete {
                self.emission_active = false;
            }
        }

        #[cfg(not(vita))]
        {
            let world = self.world_matrix();
            let emit = self.emission_active;
            if let Some(active) = simple_transition
                && let Some(runtime) = &mut self.simple
            {
                // Native CEffSParticle starts and stops by clearing the live group.
                runtime.reset();
                self.emission_active = active;
            }
            if let (Some(asset), Some(runtime)) = (&self.asset, &mut self.runtime) {
                if runtime.elapsed() < 0. {
                    runtime.update_frame(f64::from(prev), f64::from(prev), 1.)?;
                }
                if dt > 0. {
                    runtime.update_frame(f64::from(prev), f64::from(now), 1.)?;
                    runtime.drain_simulated_with_loop_override(
                        world,
                        &asset.shapes,
                        &asset.shape_matrices,
                        rng,
                        DEFAULT_BIRTH_BUDGET,
                        emit,
                        self.first_emitter_loop,
                    )?;
                }
            }
        }

        Ok(self.finished())
    }

    pub fn finished(&self) -> bool {
        #[cfg(not(vita))]
        if self.is_simple && self.simple.is_none() {
            return true;
        }
        let tracks_done = self
            .tracks
            .iter()
            .all(|slot| slot.state == TrackState::Done);
        #[cfg(not(vita))]
        let live_particles = self.runtime.as_ref().map_or(0, ParticleRuntime::live_count);
        #[cfg(vita)]
        let live_particles = 0usize;
        #[cfg(not(vita))]
        let simple_empty = self.simple.as_ref().is_none_or(SParticleRuntime::is_empty);
        #[cfg(vita)]
        let simple_empty = true;
        tracks_done && live_particles == 0 && simple_empty
    }

    #[cfg(not(vita))]
    fn world_matrix(&self) -> [f32; 16] {
        let pos = self.position();
        let s = self.scale;
        [
            s, 0., 0., 0., 0., s, 0., 0., 0., 0., s, 0., pos[0], pos[1], pos[2], 1.,
        ]
    }

    #[cfg(not(vita))]
    pub fn prepare_draws(
        &self,
        view: &[[f32; 4]; 4],
        projection: &QuadProjection,
        resources: &BTreeMap<String, QuadTextureResource>,
        quad_context: QuadRenderContext,
        out: &mut Vec<ClipSpaceQuadDraw>,
    ) -> Result<(), PlaybackError> {
        if let Some(runtime) = &self.simple {
            return runtime.prepare_draws(
                self.position(),
                &self.simple_rotation,
                view,
                projection,
                resources,
                quad_context,
                out,
            );
        }
        let (Some(asset), Some(runtime)) = (&self.asset, &self.runtime) else {
            return Ok(());
        };
        if runtime.live_count() == 0 {
            return Ok(());
        }
        let view_flat = flatten_matrix(view);
        let matrix = if asset.definition.settings[0] == 0 {
            view_flat
        } else {
            multiply_row_major(&self.world_matrix(), &view_flat)
        };
        let context = particle_render_context(quad_context);
        for group_index in 0..runtime.group_count() {
            let Some(packet) = runtime.prepare_group_draw(&asset.par_path, group_index, &matrix)?
            else {
                continue;
            };
            let Some(texture_name) = &packet.texture_name else {
                continue;
            };
            let resource = resources
                .get(texture_name)
                .ok_or(PlaybackError::InvalidParameters)?;
            let draw = packet.gpu_draw(projection, resource, context)?;
            out.try_reserve(1)
                .map_err(|_| PlaybackError::AllocationFailed)?;
            out.push(draw);
        }
        Ok(())
    }
}

#[cfg(not(vita))]
pub fn particle_render_context(quad_context: QuadRenderContext) -> ParticleRenderContext {
    ParticleRenderContext {
        depth_test: quad_context.depth_test,
        depth_function: 2,
        cull_mode: 1,
        fog_enabled: quad_context.fog_enabled,
        alpha_operation: 4,
        alpha_arguments: [2, 0],
        alpha_function: 5,
        alpha_reference: 0,
        sampler: quad_context.sampler,
    }
}

fn parse_tracks(
    tracks: &[EffectTrack],
    clock: f32,
    is_simple: bool,
) -> Result<Vec<TrackSlot>, PlaybackError> {
    let mut parsed = Vec::with_capacity(tracks.len());
    for track in tracks {
        parsed.push(TrackSlot {
            track: ParticleTrack::from_track(track, is_simple)?,
            queued_at: clock,
            state: TrackState::Waiting,
        });
    }
    Ok(parsed)
}

fn apply_track_step(
    track: &ParticleTrack,
    dt: f32,
    elapsed: f32,
    scale: &mut f32,
    base_pos: &mut [f32; 3],
    offset: &mut [f32; 3],
) -> Result<(), PlaybackError> {
    if track.scale_speed != 0. {
        *scale += dt * track.scale_speed;
        if !scale.is_finite() {
            return Err(PlaybackError::InvalidParameters);
        }
        if *scale <= 0. {
            *scale = MIN_SCALE;
        }
    }
    for axis in 0..3 {
        base_pos[axis] += track.velocity[axis] * dt;
        if !base_pos[axis].is_finite() {
            return Err(PlaybackError::InvalidParameters);
        }
    }
    if track.orbit_radius != 0. {
        let len_sq = track.orbit_axis[0] * track.orbit_axis[0]
            + track.orbit_axis[1] * track.orbit_axis[1]
            + track.orbit_axis[2] * track.orbit_axis[2];
        if len_sq > 0. {
            let inv = 1. / len_sq.sqrt();
            let axis = [
                track.orbit_axis[0] * inv,
                track.orbit_axis[1] * inv,
                track.orbit_axis[2] * inv,
            ];
            let angle = elapsed * track.orbit_speed;
            let mat = axis_angle_matrix(axis, angle)?;
            *offset = [
                mat[2][0] * track.orbit_radius,
                mat[2][1] * track.orbit_radius,
                mat[2][2] * track.orbit_radius,
            ];
        } else {
            *offset = [0., 0., track.orbit_radius];
        }
    } else {
        *offset = [0.; 3];
    }
    if offset.iter().any(|v| !v.is_finite()) {
        return Err(PlaybackError::InvalidParameters);
    }
    Ok(())
}

fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[cfg(not(vita))]
fn flatten_matrix(m: &[[f32; 4]; 4]) -> [f32; 16] {
    let mut out = [0.; 16];
    for row in 0..4 {
        for col in 0..4 {
            out[row * 4 + col] = m[row][col];
        }
    }
    out
}

#[cfg(not(vita))]
fn multiply_row_major(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.; 16];
    for row in 0..4 {
        for col in 0..4 {
            out[row * 4 + col] = a[row * 4] * b[col]
                + a[row * 4 + 1] * b[4 + col]
                + a[row * 4 + 2] * b[8 + col]
                + a[row * 4 + 3] * b[12 + col];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(vita))]
    fn water_magic_origin_updates_without_resetting_the_particle_clock() {
        let template = particle_template(Some("effect/slht.par"), [1., 2., 3.], 1.);
        let mut playback = ParticlePlayback::new(&template, &[], [10., 20., 30.], 0.).unwrap();
        playback.set_origin([50., 60., 70.]);
        assert_eq!(playback.position(), [51., 62., 73.]);
        playback.set_origin([f32::NAN, 0., 0.]);
        assert_eq!(playback.position(), [51., 62., 73.]);
        assert_eq!(playback.clock, 0.);
    }

    fn particle_template(resource: Option<&str>, offset: [f32; 3], scale: f32) -> EffectTemplate {
        let mut properties = [0u32; 28];
        properties[4] = offset[0].to_bits();
        properties[5] = offset[1].to_bits();
        properties[6] = offset[2].to_bits();
        properties[8] = scale.to_bits();
        EffectTemplate {
            id: 10,
            kind: EffectKind::Particle,
            name: "test_particle".to_owned(),
            resource_name: resource.map(str::to_owned),
            audio_prefix: None,
            properties,
        }
    }

    fn particle_track(
        delay: f32,
        duration: f32,
        scale_speed: f32,
        velocity: [f32; 3],
        orbit_axis: [f32; 3],
        orbit_radius: f32,
        orbit_speed: f32,
    ) -> EffectTrack {
        let mut words = [0u32; 31];
        words[0] = scale_speed.to_bits();
        words[1] = velocity[0].to_bits();
        words[2] = velocity[1].to_bits();
        words[3] = velocity[2].to_bits();
        words[5] = orbit_axis[0].to_bits();
        words[6] = orbit_axis[1].to_bits();
        words[7] = orbit_axis[2].to_bits();
        words[8] = orbit_radius.to_bits();
        words[9] = orbit_speed.to_bits();
        words[18] = delay.to_bits();
        words[19] = duration.to_bits();
        EffectTrack { words }
    }

    #[test]
    fn particle_playback_steps_delay_velocity_scale_floor_and_emission_lifecycle() {
        let template = particle_template(Some("effect\\test\\fire.par"), [1., 2., 3.], 2.);
        let track = particle_track(0.5, 1.0, -4.0, [2., 0., -1.], [0., 1., 0.], 0., 0.);
        let mut playback = ParticlePlayback::new(&template, &[track], [10., 20., 30.], 0.).unwrap();
        #[cfg(not(vita))]
        let mut rng = ParticleRng::new(1);

        assert_eq!(playback.position(), [11., 22., 33.]);
        assert_eq!(playback.scale(), 2.);
        assert!(!playback.emission_active());
        assert!(!playback.finished());

        // Still before delay: emission remains inactive.
        assert!(
            !playback
                .advance_to(
                    0.25,
                    #[cfg(not(vita))]
                    &mut rng,
                )
                .unwrap()
        );
        assert!(!playback.emission_active());

        // Crosses delay (0.5): emission activates, dt=0.5 applies scale_speed and velocity.
        assert!(
            !playback
                .advance_to(
                    0.75,
                    #[cfg(not(vita))]
                    &mut rng,
                )
                .unwrap()
        );
        assert!(playback.emission_active());
        assert_eq!(playback.scale(), MIN_SCALE);
        assert_eq!(playback.position(), [12., 22., 32.5]);

        // Past start_time (0.75) + duration (1.0): emission stops and playback finishes.
        assert!(
            playback
                .advance_to(
                    1.75,
                    #[cfg(not(vita))]
                    &mut rng,
                )
                .unwrap()
        );
        assert!(!playback.emission_active());
        assert!(playback.finished());
    }

    #[test]
    #[cfg(not(vita))]
    fn sparticle_playback_rotates_the_emitter_and_ignores_particle_scale_fields() {
        let mut template = particle_template(Some("test.par"), [1., 2., 3.], f32::NAN);
        template.kind = EffectKind::SParticle;
        template.properties[12] = 90f32.to_bits();
        template.properties[7] = 90f32.to_bits();
        let track = particle_track(0., 1., f32::NAN, [2., 0., 0.], [0.; 3], 0., 0.);
        let mut playback = ParticlePlayback::new(&template, &[track], [0.; 3], 0.).unwrap();
        let mut rng = ParticleRng::new(1);

        // Local +Y rotates to +Z about X, then to +X about Y.
        for (got, expected) in playback.simple_rotation[1]
            .into_iter()
            .zip([1., 0., 0., 0.])
        {
            assert!((got - expected).abs() < 1e-5);
        }
        playback.advance_to(0.5, &mut rng).unwrap();
        assert_eq!(playback.scale(), 1.);
        assert_eq!(playback.position(), [2., 2., 3.]);
    }

    #[test]
    fn particle_template_rejects_missing_or_traversal_resource_paths() {
        assert!(ParticleTemplate::from_template(&particle_template(None, [0.; 3], 1.)).is_err());
        assert!(
            ParticleTemplate::from_template(&particle_template(Some("../bad.par"), [0.; 3], 1.))
                .is_err()
        );
    }
}
