//! Clean-room PAL3/PAL3A `CEffShock` (`EffectKind::Shock`, `0x346f181e`) playback
//! and GPU draw submission via the shared `ClipSpaceQuadDraw` / `QuadSubmission` pipeline.
//!
//! Recovered from `PAL3unpacked.exe` (`CEffShock` vtable `0x56fadc`:
//! `Init` `0x4d3a50`, `Create` `0x4d3ad0`, `Update` `0x4d3dc0`, `Render` `0x4d4110`,
//! `CallTask` `0x4d4340`, `RunTask` `0x4d4570`, `ResetPhases` `0x4d45d0`,
//! `InitGeometry` `0x4d48b0`, `LoadAtlas` `0x4d49f0`, `LoadTexture` `0x4d4ab0`).

use std::rc::Rc;

use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};

use super::{
    effect_playback::PlaybackError, particle_shapes::ParticleRng, quad_primitives::QuadDraw,
};

const MAX_SHOCK_TRACKS: usize = 8;
const MAX_SHOCK_QUADS: usize = 4096;

#[derive(Clone, Debug)]
pub struct ShockTemplate {
    pub texture_name: String,
    pub atlas: [[f32; 4]; 256],
    pub frame_count: u8,
    pub frame_speed: f32,
    pub pos_offset: [f32; 3],
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    pub initial_scale: f32,
    pub initial_color: u32,
    pub additive: bool,
    pub no_z: bool,
    pub rows: usize,
    pub cols: usize,
    pub quad_width: f32,
    pub quad_height: f32,
    pub col_phase_step: f32,
    pub row_overlap: f32,
    pub base_quads: Vec<QuadDraw>,
}

impl ShockTemplate {
    pub fn from_template(template: &EffectTemplate) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Shock {
            return Err(PlaybackError::UnsupportedKind);
        }
        let texture_name = template
            .resource_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .ok_or(PlaybackError::InvalidParameters)?
            .to_string();

        let p = &template.properties;
        let atlas_cols = p[0] as i32;
        let atlas_rows = p[1] as i32;
        if atlas_cols <= 0 || atlas_rows <= 0 {
            return Err(PlaybackError::InvalidParameters);
        }
        let atlas = build_atlas(atlas_cols, atlas_rows)?;

        let frame_count = (p[2] & 0xff) as u8;
        if frame_count == 0 {
            return Err(PlaybackError::InvalidParameters);
        }
        let frame_speed = f32::from_bits(p[3]);
        let pos_offset = [
            f32::from_bits(p[4]),
            f32::from_bits(p[5]),
            f32::from_bits(p[6]),
        ];
        let rot_y = f32::from_bits(p[7]);
        let initial_scale = f32::from_bits(p[8]);
        let initial_color = p[9];
        let additive = ((p[11] >> 8) & 0xff) != 0;
        let no_z = ((p[11] >> 24) & 0xff) != 0;
        let rot_x = f32::from_bits(p[12]);
        let rot_z = f32::from_bits(p[13]);

        let rows_f = f32::from_bits(p[14]);
        let cols_f = f32::from_bits(p[15]);
        let quad_width = f32::from_bits(p[16]);
        let quad_height = f32::from_bits(p[19]);
        let col_phase_step = f32::from_bits(p[20]);
        let row_overlap = f32::from_bits(p[25]);

        if [
            frame_speed,
            pos_offset[0],
            pos_offset[1],
            pos_offset[2],
            rot_x,
            rot_y,
            rot_z,
            initial_scale,
            rows_f,
            cols_f,
            quad_width,
            quad_height,
            col_phase_step,
            row_overlap,
        ]
        .iter()
        .any(|v| !v.is_finite())
        {
            return Err(PlaybackError::InvalidParameters);
        }

        // Native `CEffShock::Create` (`0x4d3b8a..0x4d3bca`) truncates via `_ftol`.
        let rows = rows_f as i32;
        let cols = cols_f as i32;
        if rows <= 0 || cols <= 0 {
            return Err(PlaybackError::InvalidParameters);
        }
        let rows = rows as usize;
        let cols = cols as usize;
        let quad_count = rows
            .checked_mul(cols)
            .ok_or(PlaybackError::InvalidParameters)?;
        if quad_count == 0 || quad_count > MAX_SHOCK_QUADS {
            return Err(PlaybackError::InvalidParameters);
        }

        let base_quads = build_shock_quads(rows, cols, quad_width, quad_height, row_overlap)?;

        Ok(Self {
            texture_name,
            atlas,
            frame_count,
            frame_speed,
            pos_offset,
            rot_x,
            rot_y,
            rot_z,
            initial_scale,
            initial_color,
            additive,
            no_z,
            rows,
            cols,
            quad_width,
            quad_height,
            col_phase_step,
            row_overlap,
            base_quads,
        })
    }

    pub fn material_slot(&self) -> usize {
        2 * usize::from(!self.no_z) + usize::from(!self.additive)
    }
}

/// Native `CEffShock::LoadAtlas` (`0x4d49f0..0x4d4aa7`): 256-cell `[u0, v0, u1, v1]` table.
fn build_atlas(cols: i32, rows: i32) -> Result<[[f32; 4]; 256], PlaybackError> {
    if cols <= 0 || rows <= 0 {
        return Err(PlaybackError::InvalidParameters);
    }
    let cols_u = cols as usize;
    let rows_u = rows as usize;
    if cols_u.saturating_mul(rows_u) > 256 {
        return Err(PlaybackError::InvalidParameters);
    }
    let inv_cols = 1.0_f32 / (cols as f32);
    let inv_rows = 1.0_f32 / (rows as f32);
    let mut atlas = [[0.0_f32; 4]; 256];
    let mut idx = 0usize;
    for r in 0..rows_u {
        let v_top = 1.0_f32 - (r as f32) * inv_rows;
        let v_bot = 1.0_f32 - ((r as f32) * inv_rows + inv_rows);
        for c in 0..cols_u {
            let u0 = (c as f32) * inv_cols;
            let u1 = u0 + inv_cols;
            atlas[idx] = [u0, v_bot, u1, v_top];
            idx += 1;
        }
    }
    Ok(atlas)
}

/// Native `CEffShock::InitGeometry` (`0x4d48b0..0x4d49e8`):
/// builds `rows * cols` stacked quads centered on X (`[-width/2, +width/2]`),
/// stepping upward by `quad_height - row_overlap` each row.
fn build_shock_quads(
    rows: usize,
    cols: usize,
    quad_width: f32,
    quad_height: f32,
    row_overlap: f32,
) -> Result<Vec<QuadDraw>, PlaybackError> {
    let mut quads = Vec::new();
    quads
        .try_reserve_exact(rows * cols)
        .map_err(|_| PlaybackError::AllocationFailed)?;

    let x_left = quad_width * -0.5;
    let mut y_top = quad_height;

    for _ in 0..rows {
        for _ in 0..cols {
            let v0 = [x_left, y_top, 0.0];
            let v1 = [x_left + quad_width, y_top, 0.0];
            let v2 = [x_left + quad_width, y_top - quad_height, 0.0];
            let v3 = [x_left, y_top - quad_height, 0.0];
            if [v0, v1, v2, v3].iter().flatten().any(|v| !v.is_finite()) {
                return Err(PlaybackError::InvalidParameters);
            }
            quads.push(QuadDraw {
                primitive_slot: quads.len(),
                vertices: [v0, v1, v2, v3],
                uv_rect: [0.0; 4],
                color: 0,
            });
        }
        y_top += quad_height - row_overlap;
    }

    Ok(quads)
}

#[derive(Clone, Copy, Debug)]
struct ShockPhase {
    max_cycles: f32,
    cur_frame: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrackState {
    Waiting,
    Running,
    Done,
}

#[derive(Clone, Copy, Debug)]
struct ShockTrack {
    delay: f32,
    duration: f32,
    base_cycles: i32,
    queued_at: f32,
    started_at: f32,
    state: TrackState,
}

pub struct ShockPlayback {
    template: Rc<ShockTemplate>,
    pos: [f32; 3],
    rot: [f32; 3],
    scale: f32,
    color: u32,
    clock: f32,
    finished: bool,
    tracks: Vec<ShockTrack>,
    phases: Vec<ShockPhase>,
    quads: Vec<QuadDraw>,
}

impl ShockPlayback {
    pub fn new(
        template: Rc<ShockTemplate>,
        origin: [f32; 3],
        now: f32,
    ) -> Result<Self, PlaybackError> {
        if !now.is_finite() || origin.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let quad_count = template.base_quads.len();
        let mut phases = Vec::new();
        phases
            .try_reserve_exact(quad_count)
            .map_err(|_| PlaybackError::AllocationFailed)?;
        phases.resize(
            quad_count,
            ShockPhase {
                max_cycles: 0.0,
                cur_frame: 0.0,
            },
        );
        Ok(Self {
            pos: [
                origin[0] + template.pos_offset[0],
                origin[1] + template.pos_offset[1],
                origin[2] + template.pos_offset[2],
            ],
            rot: [template.rot_x, template.rot_y, template.rot_z],
            scale: template.initial_scale,
            color: template.initial_color,
            clock: now,
            finished: false,
            tracks: Vec::new(),
            phases,
            quads: template.base_quads.clone(),
            template,
        })
    }

    pub fn texture_name(&self) -> &str {
        &self.template.texture_name
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    pub fn reset(&mut self, origin: [f32; 3], now: f32) -> Result<(), PlaybackError> {
        if !now.is_finite() || origin.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        self.pos = [
            origin[0] + self.template.pos_offset[0],
            origin[1] + self.template.pos_offset[1],
            origin[2] + self.template.pos_offset[2],
        ];
        self.rot = [
            self.template.rot_x,
            self.template.rot_y,
            self.template.rot_z,
        ];
        self.scale = self.template.initial_scale;
        self.color = self.template.initial_color;
        self.clock = now;
        self.finished = false;
        self.tracks.clear();
        for phase in &mut self.phases {
            *phase = ShockPhase {
                max_cycles: 0.0,
                cur_frame: 0.0,
            };
        }
        self.quads.clone_from(&self.template.base_quads);
        Ok(())
    }

    pub fn schedule(&mut self, track: &EffectTrack) -> Result<(), PlaybackError> {
        if self.tracks.len() >= MAX_SHOCK_TRACKS {
            return Err(PlaybackError::InvalidParameters);
        }
        let delay = f32::from_bits(track.words[18]);
        let duration = f32::from_bits(track.words[19]);
        let base_cycles = track.words[20] as i32;
        if !delay.is_finite() || !duration.is_finite() {
            return Err(PlaybackError::InvalidParameters);
        }
        self.tracks.push(ShockTrack {
            delay,
            duration,
            base_cycles,
            queued_at: self.clock,
            started_at: self.clock,
            state: TrackState::Waiting,
        });
        Ok(())
    }

    /// Native `CEffShock::ResetPhases` (`0x4d45d0..0x4d46fa`).
    fn reset_phases(&mut self, base_cycles: i32, rng: &mut ParticleRng) {
        let modulus = (self.template.frame_count as i32) * 100;
        let base_f = base_cycles as f32;
        for phase in &mut self.phases {
            let r = (rng.next_u15() as i32) % modulus;
            let cur_frame = (r as f32) * 0.01_f32;
            phase.cur_frame = cur_frame;
            phase.max_cycles = base_f + cur_frame;
        }
        let mut idx = 0usize;
        for _ in 0..self.template.rows {
            for col in 0..self.template.cols {
                self.phases[idx].max_cycles += (col as f32) * self.template.col_phase_step;
                idx += 1;
            }
        }
    }

    pub fn advance_to(&mut self, now: f32, rng: &mut ParticleRng) -> Result<(), PlaybackError> {
        if !now.is_finite() || now < self.clock {
            return Err(PlaybackError::InvalidClock);
        }
        let dt = now - self.clock;
        self.clock = now;

        let mut triggered_cycles: Vec<i32> = Vec::new();
        for track in &mut self.tracks {
            if track.state == TrackState::Done {
                continue;
            }
            if track.state == TrackState::Waiting {
                if track.delay < 0.0 || (now - track.queued_at) > track.delay {
                    track.state = TrackState::Running;
                    track.started_at = now;
                    triggered_cycles.push(track.base_cycles);
                } else {
                    continue;
                }
            }
            if track.state == TrackState::Running && (now - track.started_at) >= track.duration {
                track.state = TrackState::Done;
            }
        }

        for base_cycles in triggered_cycles {
            self.reset_phases(base_cycles, rng);
        }

        self.tracks.retain(|track| track.state != TrackState::Done);
        if self.tracks.is_empty() {
            self.finished = true;
        }

        let fc = self.template.frame_count as i32;
        let fc_f32 = if fc <= 0 { 1.0 } else { fc as f32 };
        let frame_step = dt * self.template.frame_speed;

        for (phase, quad) in self.phases.iter_mut().zip(self.quads.iter_mut()) {
            phase.cur_frame += frame_step;
            if fc_f32 * phase.max_cycles < phase.cur_frame {
                quad.uv_rect = [0.0; 4];
                quad.color = 0;
            } else {
                let frame_idx = (phase.cur_frame.round() as i32).unsigned_abs() as usize
                    % (self.template.frame_count as usize);
                quad.uv_rect = self.template.atlas[frame_idx];
                quad.color = self.color;
            }
        }

        Ok(())
    }

    /// Builds the native `CEffShock::Render` (`0x4d423e..0x4d42e0`) transform:
    /// `Scale(s, s, s) * Rz(rot_z) * Ry(rot_y) * Rx(rot_x) * Translate(pos) * view`.
    #[cfg(not(vita))]
    fn render_transform(&self, view: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
        let s = self.scale;
        let scale = [
            [s, 0.0, 0.0, 0.0],
            [0.0, s, 0.0, 0.0],
            [0.0, 0.0, s, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let rx = rot_x_matrix(self.rot[0]);
        let ry = rot_y_matrix(self.rot[1]);
        let rz = rot_z_matrix(self.rot[2]);
        let translate = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [self.pos[0], self.pos[1], self.pos[2], 1.0],
        ];
        let m = mul_matrix(scale, rz);
        let m = mul_matrix(m, ry);
        let m = mul_matrix(m, rx);
        let m = mul_matrix(m, translate);
        mul_matrix(m, view)
    }

    #[cfg(not(vita))]
    pub(super) fn prepare_draws(
        &self,
        view: [[f32; 4]; 4],
        projection: &super::quad_projection::QuadProjection,
        texture: std::sync::Arc<radiance::rendering::TextureDef>,
        context: super::quad_material::QuadRenderContext,
        out: &mut Vec<radiance::rendering::ClipSpaceQuadDraw>,
    ) -> Result<(), PlaybackError> {
        if self.finished || self.quads.is_empty() {
            return Ok(());
        }
        let submission = super::quad_draw::QuadSubmission {
            material_slot: self.template.material_slot(),
            transform: self.render_transform(view),
            quads: &self.quads,
        };
        let draw = submission.gpu_draw(projection, texture, context)?;
        out.try_reserve(1)
            .map_err(|_| PlaybackError::AllocationFailed)?;
        out.push(draw);
        Ok(())
    }
}

#[cfg(not(vita))]
fn mul_matrix(lhs: [[f32; 4]; 4], rhs: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0_f32; 4]; 4];
    for r in 0..4 {
        for c in 0..4 {
            out[r][c] = lhs[r][0] * rhs[0][c]
                + lhs[r][1] * rhs[1][c]
                + lhs[r][2] * rhs[2][c]
                + lhs[r][3] * rhs[3][c];
        }
    }
    out
}

#[cfg(not(vita))]
fn rot_x_matrix(deg: f32) -> [[f32; 4]; 4] {
    let (s, c) = deg.to_radians().sin_cos();
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, c, s, 0.0],
        [0.0, -s, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

#[cfg(not(vita))]
fn rot_y_matrix(deg: f32) -> [[f32; 4]; 4] {
    let (s, c) = deg.to_radians().sin_cos();
    [
        [c, 0.0, -s, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [s, 0.0, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

#[cfg(not(vita))]
fn rot_z_matrix(deg: f32) -> [[f32; 4]; 4] {
    let (s, c) = deg.to_radians().sin_cos();
    [
        [c, s, 0.0, 0.0],
        [-s, c, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_template() -> EffectTemplate {
        let mut p = [0u32; 28];
        p[0] = 2; // atlas_cols
        p[1] = 2; // atlas_rows
        p[2] = 4; // frame_count = 4
        p[3] = 10.0_f32.to_bits(); // frame_speed
        p[8] = 1.0_f32.to_bits(); // initial_scale
        p[9] = 0xffff_8844; // initial_color
        p[11] = (1 << 8) | (1 << 24); // additive + no_z
        p[14] = 2.0_f32.to_bits(); // rows = 2
        p[15] = 3.0_f32.to_bits(); // cols = 3
        p[16] = 20.0_f32.to_bits(); // quad_width
        p[19] = 30.0_f32.to_bits(); // quad_height
        p[20] = 0.5_f32.to_bits(); // col_phase_step
        p[25] = 5.0_f32.to_bits(); // row_overlap
        EffectTemplate {
            id: 21,
            kind: EffectKind::Shock,
            name: "test-shock".to_string(),
            audio_prefix: None,
            resource_name: Some("effect\\shock.tga".to_string()),
            properties: p,
        }
    }

    #[test]
    fn shock_geometry_stacks_rows_with_overlap_and_centered_x() {
        let tpl = ShockTemplate::from_template(&sample_template()).unwrap();
        assert_eq!(tpl.rows, 2);
        assert_eq!(tpl.cols, 3);
        assert_eq!(tpl.base_quads.len(), 6);
        assert_eq!(tpl.material_slot(), 0); // additive + no_z

        // Row 0: y_top = 30, y_bot = 0, x in [-10, 10]
        assert_eq!(tpl.base_quads[0].vertices[0], [-10.0, 30.0, 0.0]);
        assert_eq!(tpl.base_quads[0].vertices[2], [10.0, 0.0, 0.0]);
        // Row 1: y_top = 30 + (30 - 5) = 55, y_bot = 25
        assert_eq!(tpl.base_quads[3].vertices[0], [-10.0, 55.0, 0.0]);
        assert_eq!(tpl.base_quads[3].vertices[2], [10.0, 25.0, 0.0]);
    }

    #[test]
    fn shock_playback_resets_phases_animates_hides_expired_and_prepares_draw() {
        let tpl = Rc::new(ShockTemplate::from_template(&sample_template()).unwrap());
        let mut pb = ShockPlayback::new(tpl, [1.0, 2.0, 3.0], 0.0).unwrap();
        let mut words = [0u32; 31];
        words[18] = 0.0_f32.to_bits(); // delay
        words[19] = 2.0_f32.to_bits(); // duration
        words[20] = 2; // base_cycles = 2
        pb.schedule(&EffectTrack { words }).unwrap();

        let mut rng = ParticleRng::new(1);
        pb.advance_to(0.1, &mut rng).unwrap();
        assert!(!pb.finished());
        assert!(pb.quads.iter().any(|q| q.color == 0xffff_8844));

        #[cfg(not(vita))]
        {
            use super::super::{quad_material::QuadRenderContext, quad_projection::QuadProjection};
            use radiance::rendering::{MipmapMode, TextureStore};
            let proj = QuadProjection::perspective(60., 800, 600, 1., 1000., 0).unwrap();
            let tex = TextureStore::get_or_update_straight("test::shock-draw", || {
                Some(image::RgbaImage::from_pixel(
                    2,
                    2,
                    image::Rgba([255, 255, 255, 255]),
                ))
            });
            let mut draws = Vec::new();
            pb.prepare_draws(
                super::super::quad_draw::IDENTITY,
                &proj,
                tex,
                QuadRenderContext::frame_baseline(MipmapMode::Linear),
                &mut draws,
            )
            .unwrap();
            assert_eq!(draws.len(), 1);
            assert_eq!(
                draws[0].material().shader(),
                &crate::openpal3::presentation::PAL3_QUAD_PROGRAM
            );
            assert_eq!(draws[0].vertices().count(), 6 * 6);
        }

        // Advance past duration -> finished.
        pb.advance_to(2.5, &mut rng).unwrap();
        assert!(pb.finished());
    }
}
