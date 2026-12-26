//! PAL4 projected field picker, cursor-claim cache, and Ctrl-peek arbitration
//! (`0x005e9320`, `0x007bb440`, `0x0043c5c0`, `0x005a64f0`, `0x0064e060`,
//! `0x00425020`, `0x00424ab0`, `0x004245c1`, `0x00423a48`, `0x004236b0`).
//!
//! All state here is strictly scene-scoped (owned by `Pal4GameContext` and
//! recreated on scene load) and must never be persisted into save slots.

use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt, ISkinnedMeshComponent, IStaticMeshComponent},
    components::mesh::{StaticMeshComponent, skinned_mesh::SkinnedMeshComponent},
    math::{Mat44, Vec3},
};

use super::action_reducer::Pal4ActionReducer;

fn transform_point(m: &Mat44, p: &Vec3) -> Vec3 {
    Vec3::new(
        m[0][0] * p.x + m[0][1] * p.y + m[0][2] * p.z + m[0][3],
        m[1][0] * p.x + m[1][1] * p.y + m[1][2] * p.z + m[1][3],
        m[2][0] * p.x + m[2][1] * p.y + m[2][2] * p.z + m[2][3],
    )
}

/// World-space pick segment built from signed client coordinates and a
/// confirmed camera raster (`0x005e9320 -> 0x007bb440`).
#[derive(Debug, Clone, Copy)]
pub struct PickSegment {
    pub start: Vec3,
    pub end: Vec3,
}

pub(super) struct ProjectedEvfRay {
    world_to_camera: Mat44,
    near: Vec3,
    direction: Vec3,
}

impl ProjectedEvfRay {
    pub(super) fn new(segment: &PickSegment, camera_world: &Mat44) -> Self {
        let world_to_camera = Mat44::inversed(camera_world);
        Self {
            near: transform_point(&world_to_camera, &segment.start),
            // Retail passes the transformed far point, not far minus near.
            direction: transform_point(&world_to_camera, &segment.end),
            world_to_camera,
        }
    }

    #[cfg(test)]
    pub(super) fn test_line(near: Vec3, direction: Vec3) -> Self {
        Self {
            world_to_camera: Mat44::new_identity(),
            near,
            direction,
        }
    }
}

/// Build the world-space pick segment for signed client coordinates
/// `(client_x, client_y)` against the confirmed allocated scene raster
/// `(raster_w, raster_h)` and live camera pose (`0x005e9320 -> 0x007bb440`).
///
/// Exact retail invariants:
/// - No clamping of `(client_x, client_y)` (negative / out-of-bounds pixels
///   project linearly outside the frustum).
/// - No DPI rescaling and no half-pixel offset.
/// - Longest-axis perspective half-window (`longest_axis_half_tan`, `0.5` in PAL4).
/// - Returns `None` if `raster_w == 0`, `raster_h == 0`, or clip planes are invalid.
pub fn build_client_pick_ray(
    client_cursor: (i32, i32),
    confirmed_raster: (u32, u32),
    camera_world: &Mat44,
    near_clip: f32,
    far_clip: f32,
    longest_axis_half_tan: f32,
) -> Option<PickSegment> {
    let (raster_w, raster_h) = confirmed_raster;
    if raster_w == 0
        || raster_h == 0
        || !near_clip.is_finite()
        || !far_clip.is_finite()
        || far_clip <= near_clip
        || !longest_axis_half_tan.is_finite()
        || longest_axis_half_tan <= 0.0
    {
        return None;
    }

    let w = raster_w as f32;
    let h = raster_h as f32;
    let aspect = w / h;
    let (half_x, half_y) = if aspect >= 1.0 {
        (longest_axis_half_tan, longest_axis_half_tan / aspect)
    } else {
        (longest_axis_half_tan * aspect, longest_axis_half_tan)
    };

    // Unclamped linear interpolation across the frustum corners, no half-pixel offset.
    let ndc_x = 2.0 * (client_cursor.0 as f32 / w) - 1.0;
    let ndc_y = 1.0 - 2.0 * (client_cursor.1 as f32 / h);

    // Radiance camera looks along -Z in local space (+X right, +Y up).
    let dir_cam = Vec3::new(ndc_x * half_x, ndc_y * half_y, -1.0);
    let near_cam = Vec3::new(
        dir_cam.x * near_clip,
        dir_cam.y * near_clip,
        dir_cam.z * near_clip,
    );
    let far_cam = Vec3::new(
        dir_cam.x * far_clip,
        dir_cam.y * far_clip,
        dir_cam.z * far_clip,
    );

    Some(PickSegment {
        start: transform_point(camera_world, &near_cam),
        end: transform_point(camera_world, &far_cam),
    })
}

/// Möller–Trumbore line-segment / triangle intersection returning the
/// normalized segment fraction `t in [0.0, 1.0]` along `start -> end`.
pub fn intersect_triangle_segment(
    start: &Vec3,
    delta: &Vec3,
    v0: &Vec3,
    v1: &Vec3,
    v2: &Vec3,
) -> Option<f32> {
    let e1 = Vec3::sub(v1, v0);
    let e2 = Vec3::sub(v2, v0);
    let p = Vec3::cross(delta, &e2);
    let det = Vec3::dot(&e1, &p);
    if det.abs() <= 1e-8 {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = Vec3::sub(start, v0);
    let u = Vec3::dot(&tvec, &p) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = Vec3::cross(&tvec, &e1);
    let v = Vec3::dot(delta, &q) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = Vec3::dot(&e2, &q) * inv_det;
    if (0.0..=1.0).contains(&t) {
        Some(t)
    } else {
        None
    }
}

/// EVF picking (`0x0064d4f0`) ranks intersections by unsigned distance
/// from the near point, even behind that point or beyond the far clip.
fn intersect_triangle_line_distance(
    origin: &Vec3,
    direction: &Vec3,
    v0: &Vec3,
    v1: &Vec3,
    v2: &Vec3,
) -> Option<f32> {
    let e1 = Vec3::sub(v1, v0);
    let e2 = Vec3::sub(v2, v0);
    let p = Vec3::cross(direction, &e2);
    let det = Vec3::dot(&e1, &p);
    if det == 0. || !det.is_finite() {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = Vec3::sub(origin, v0);
    let u = Vec3::dot(&tvec, &p) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = Vec3::cross(&tvec, &e1);
    let v = Vec3::dot(direction, &q) * inv_det;
    if !(v >= 0.0 && u + v <= 1.0) {
        return None;
    }
    let w = 1.0 - u - v;
    // The native x87 routine accumulates the three weighted vertices in
    // different orders per axis. Reordering changes distance-table ties.
    let hit = Vec3::new(
        (v0.x * w + v1.x * u) + v2.x * v,
        (v2.y * v + v1.y * u) + v0.y * w,
        (v0.z * w + v2.z * v) + v1.z * u,
    );
    let offset = Vec3::sub(origin, &hit);
    let squared = Vec3::dot(&offset, &offset);
    squared
        .is_finite()
        .then(|| super::native_math::renderware_table_sqrt(squared, false))
}

pub(super) fn intersect_projected_evf(
    ray: &ProjectedEvfRay,
    vertices: &[Vec3],
    mode: u32,
    double_sided: bool,
    closed: bool,
) -> Option<f32> {
    let vertices: Vec<_> = vertices
        .iter()
        .map(|v| transform_point(&ray.world_to_camera, v))
        .collect();
    let mut nearest = None;
    let mut test = |a: usize, b: usize, c: usize| {
        if let Some(d) = intersect_triangle_line_distance(
            &ray.near,
            &ray.direction,
            &vertices[a],
            &vertices[b],
            &vertices[c],
        ) {
            if nearest.is_none_or(|best| d < best) {
                nearest = Some(d);
            }
        }
    };
    let n = vertices.len() / 2;
    match mode {
        0 | 2 if n >= 2 => {
            let closed = closed || mode == 2;
            let edges = if closed { n } else { n - 1 };
            for i in 0..edges {
                let j = (i + 1) % n;
                test(i, i + n, j);
                test(i + n, j + n, j);
            }
            if mode == 0 && double_sided {
                // The reverse strip uses the other diagonal of the quad.
                for i in (0..n - 1).rev().chain(closed.then_some(n - 1)) {
                    let j = (i + 1) % n;
                    test(j, j + n, i);
                    test(j + n, i + n, i);
                }
            }
            if mode == 2 && n >= 3 {
                zip_evf_polygon(0, n - 1, &mut test);
                zip_evf_polygon(n, 2 * n - 1, &mut test);
            }
        }
        1 if vertices.len() >= 3 => zip_evf_polygon(0, vertices.len() - 1, &mut test),
        _ => {}
    }
    nearest
}

fn zip_evf_polygon(lo: usize, hi: usize, test: &mut impl FnMut(usize, usize, usize)) {
    zip_evf_polygon_winding(lo, hi, test);
    zip_evf_polygon_winding(lo, hi, &mut |a, b, c| test(a, c, b));
}

fn zip_evf_polygon_winding(
    mut lo: usize,
    mut hi: usize,
    test: &mut impl FnMut(usize, usize, usize),
) {
    test(lo, lo + 1, hi);
    lo += 1;
    while hi - lo > 1 {
        test(lo, lo + 1, hi);
        lo += 1;
        if hi - lo > 1 {
            test(hi, lo, hi - 1);
            hi -= 1;
        }
    }
}

/// Intersect `segment` against an indexed triangle list in world space,
/// returning the smallest segment fraction `t in [0.0, 1.0]`.
#[cfg(test)]
pub fn intersect_triangles_segment(
    segment: &PickSegment,
    vertices: &[Vec3],
    indices: &[u32],
) -> Option<f32> {
    let delta = Vec3::sub(&segment.end, &segment.start);
    let mut best: Option<f32> = None;
    for tri in indices.chunks_exact(3) {
        let (Some(v0), Some(v1), Some(v2)) = (
            vertices.get(tri[0] as usize),
            vertices.get(tri[1] as usize),
            vertices.get(tri[2] as usize),
        ) else {
            continue;
        };
        if let Some(t) = intersect_triangle_segment(&segment.start, &delta, v0, v1, v2) {
            if best.is_none_or(|cur| t < cur) {
                best = Some(t);
            }
        }
    }
    best
}

/// Intersect a world-space pick segment against all visible static and skinned
/// meshes under `entity` (`0x00599930`), returning the smallest segment
/// fraction `t in [0.0, 1.0]`.
pub fn intersect_entity_segment(entity: &ComRc<IEntity>, segment: &PickSegment) -> Option<f32> {
    if !entity.enabled() || !entity.visible() {
        return None;
    }
    let delta = Vec3::sub(&segment.end, &segment.start);
    let mut best: Option<f32> = None;
    intersect_entity_segment_rec(entity, &segment.start, &delta, &mut best);
    best
}

fn intersect_entity_segment_rec(
    entity: &ComRc<IEntity>,
    start: &Vec3,
    delta: &Vec3,
    best: &mut Option<f32>,
) {
    if !entity.enabled() || !entity.visible() {
        return;
    }
    let world_matrix = *entity.world_transform().matrix();

    if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
        if let Some(mesh) = mesh.query_interface::<IStaticMeshComponent>() {
            let inner = mesh.inner::<StaticMeshComponent>();
            for geometry in inner.get_geometries().iter() {
                let positions = geometry.vertices.to_position_vec();
                for tri in geometry.indices.chunks_exact(3) {
                    let (Some(p0), Some(p1), Some(p2)) = (
                        positions.get(tri[0] as usize),
                        positions.get(tri[1] as usize),
                        positions.get(tri[2] as usize),
                    ) else {
                        continue;
                    };
                    let v0 = transform_point(&world_matrix, p0);
                    let v1 = transform_point(&world_matrix, p1);
                    let v2 = transform_point(&world_matrix, p2);
                    if let Some(t) = intersect_triangle_segment(start, delta, &v0, &v1, &v2) {
                        if best.is_none_or(|cur| t < cur) {
                            *best = Some(t);
                        }
                    }
                }
            }
        }
    }

    if let Some(mesh) = entity.get_component(ISkinnedMeshComponent::uuid()) {
        if let Some(mesh) = mesh.query_interface::<ISkinnedMeshComponent>() {
            let inner = mesh.inner::<SkinnedMeshComponent>();
            for geometry in inner.get_geometries().iter() {
                let positions = geometry.vertices.to_position_vec();
                for tri in geometry.indices.chunks_exact(3) {
                    let (Some(p0), Some(p1), Some(p2)) = (
                        positions.get(tri[0] as usize),
                        positions.get(tri[1] as usize),
                        positions.get(tri[2] as usize),
                    ) else {
                        continue;
                    };
                    let v0 = transform_point(&world_matrix, p0);
                    let v1 = transform_point(&world_matrix, p1);
                    let v2 = transform_point(&world_matrix, p2);
                    if let Some(t) = intersect_triangle_segment(start, delta, &v0, &v1, &v2) {
                        if best.is_none_or(|cur| t < cur) {
                            *best = Some(t);
                        }
                    }
                }
            }
        }
    }

    for child in entity.children() {
        intersect_entity_segment_rec(&child, start, delta, best);
    }
}

/// Select the closest projected item by segment fraction `t`, breaking ties in
/// favor of the first-visited item (`strict <`, matching `0x0043c5c0` and
/// `0x005a64f0`).
pub fn pick_closest_first_visited<T>(
    candidates: impl IntoIterator<Item = (T, f32)>,
) -> Option<(T, f32)> {
    let mut best: Option<(T, f32)> = None;
    for (item, metric) in candidates {
        if !metric.is_finite() {
            continue;
        }
        if best.as_ref().is_none_or(|(_, best_m)| metric < *best_m) {
            best = Some((item, metric));
        }
    }
    best
}

/// The three retail cursor-claim owner slots (`+0x50` Actor, `+0x54` GOB,
/// `+0x58` EVF).
#[derive(Clone)]
pub enum CursorClaimOwner {
    Actor(String),
    Gob(ComRc<IEntity>),
    Evf(usize),
}

impl std::fmt::Debug for CursorClaimOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Actor(name) => f.debug_tuple("Actor").field(name).finish(),
            Self::Gob(entity) => f.debug_tuple("Gob").field(&entity.name()).finish(),
            Self::Evf(id) => f.debug_tuple("Evf").field(id).finish(),
        }
    }
}

/// Auxiliary climb/leap owner cleared on `set_leader` and `lock_player`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum AuxFieldOwner {
    Climb,
    Leap,
}

/// Saved Ctrl-peek camera pose (`+0x38..+0x48` in retail).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CtrlPeekState {
    pub active: bool,
    pub saved_yaw: f32,
    pub saved_pitch: f32,
}

impl CtrlPeekState {
    pub fn arm(&mut self, yaw: f32, pitch: f32) {
        self.active = true;
        self.saved_yaw = yaw;
        self.saved_pitch = pitch;
    }

    pub fn clear(&mut self) {
        self.active = false;
        self.saved_yaw = 0.0;
        self.saved_pitch = 0.0;
    }
}

/// How a saved Ctrl-peek pose is restored when exiting peek.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PeekRestoreMode {
    /// Special claim (`0x00424ab0 != 0`): restore yaw then pitch immediately
    /// without seeking, and skip ordinary movement.
    ImmediateNoSeek { yaw: f32, pitch: f32 },
    /// Ordinary movement (`0x004245c1 != 0`): restore yaw then pitch with seek.
    Seek { yaw: f32, pitch: f32 },
}

/// Projected actor candidate evaluated by `0x00425020`.
#[derive(Debug, Clone)]
pub struct ProjectedActorCandidate {
    pub name: String,
    pub in_range: bool,
    pub function: Option<String>,
}

/// Projected GOB candidate evaluated by `0x00425020`.
#[derive(Clone)]
pub struct ProjectedGobCandidate {
    pub entity: ComRc<IEntity>,
    /// True if height limit and horizontal range checks pass.
    pub in_range: bool,
    /// Post-range admission result. `Some(action)` = admitted (cache + execute);
    /// `None` when `in_range == true` = post-range admission failure (consumes
    /// tick WITHOUT cache write and WITHOUT attempting EVF).
    pub admitted: bool,
}

/// Projected class-5 EVF candidate evaluated by `0x00425020` / `0x0064e060`.
#[derive(Debug, Clone)]
pub struct ProjectedEvfCandidate {
    pub id: usize,
    /// True if inclusive height tolerance and strict `< leader_diameter`
    /// horizontal distance pass.
    pub admitted: bool,
    pub function: Option<String>,
}

/// Proximity fallback candidates (examine/Space only).
#[derive(Clone, Default)]
pub struct ProximityCandidates {
    pub actor: Option<(String, Option<String>)>,
    pub gob: Option<ComRc<IEntity>>,
    pub evf: Option<(usize, Option<String>)>,
}

/// Evaluated hover/proximity snapshot fed to [`Pal4FieldClaimState::resolve_tick`].
#[derive(Clone, Default)]
pub struct FieldPickSnapshot {
    pub projected_actor: Option<ProjectedActorCandidate>,
    pub projected_gob: Option<ProjectedGobCandidate>,
    pub projected_evf: Option<ProjectedEvfCandidate>,
    pub proximity: ProximityCandidates,
}

/// Action claimed by [`Pal4FieldClaimState::resolve_tick`] (after the cache
/// slot has already been written).
#[derive(Clone)]
pub enum ClaimedAction {
    Actor {
        #[allow(dead_code)]
        name: String,
        function: Option<String>,
    },
    Gob {
        entity: ComRc<IEntity>,
    },
    Evf {
        #[allow(dead_code)]
        id: usize,
        function: Option<String>,
    },
}

/// Outcome of the GOB-to-party field cursor-claim arbitration tick (`0x00425020`).
#[derive(Clone)]
pub enum FieldClaimDecision {
    /// Escape inhibit (`escape.duration > 0 && (escape.mode & 0xf) != 0`):
    /// returned early before checking or clearing the cache.
    Inhibited,
    /// Cached owner consumed this tick (no raycast, no range check, no callback).
    ConsumedCached {
        #[allow(dead_code)]
        cleared_on_release: bool,
    },
    /// Projected GOB passed range check but failed post-range admission:
    /// consumed this tick WITHOUT cache write and WITHOUT attempting EVF.
    ConsumedGobAdmissionRejected,
    /// Fresh claim succeeded; cache slot was written BEFORE returning this action.
    Claimed(ClaimedAction),
    /// No special claim this tick; ordinary movement may proceed.
    None,
}

impl FieldClaimDecision {
    /// Whether this decision represents a special claim (`0x00424ab0 != 0`)
    /// that suppresses ordinary movement and restores Ctrl-peek without seek.
    #[cfg(test)]
    pub fn consumes_tick(&self) -> bool {
        matches!(
            self,
            Self::ConsumedCached { .. } | Self::ConsumedGobAdmissionRejected | Self::Claimed(_)
        )
    }
}

/// Scene-scoped cursor-claim, action reducer, and Ctrl-peek state owned by
/// `Pal4GameContext`. Recreated with every scene; never saved to save slots.
#[derive(Default)]
pub struct Pal4FieldClaimState {
    pub reducer: Pal4ActionReducer,
    pub cached_owner: Option<CursorClaimOwner>,
    pub aux_owner: Option<AuxFieldOwner>,
    pub peek: CtrlPeekState,
    pub selected_evf: Option<usize>,
    pub walk_suppressed_this_tick: bool,
    pub last_peek_restore: Option<PeekRestoreMode>,
}

impl Pal4FieldClaimState {
    /// Retail `set_leader` invalidation (`0x00423a48`–`0x00423a5d`):
    /// clears all 3 cursor owner slots and the aux climb/leap owner, even on
    /// same-slot assignment. Preserves reduced inputs and saved Ctrl-peek pose.
    pub fn on_set_leader(&mut self) {
        self.cached_owner = None;
        self.aux_owner = None;
    }

    /// Retail `lock_player` invalidation (`0x004236b0`):
    /// clears cursor owner slots, aux owner, saved Ctrl-peek fields, and
    /// resets raw + reduced inputs (`0x00407760`).
    pub fn on_lock_player(&mut self) {
        self.cached_owner = None;
        self.aux_owner = None;
        self.peek.clear();
        self.selected_evf = None;
        self.walk_suppressed_this_tick = false;
        self.last_peek_restore = None;
        self.reducer.reset();
    }

    /// Ordinary movement entry (`0x004245c1 != 0`): if Ctrl-peek is active,
    /// restores saved yaw then pitch WITH seek and clears the peek fields.
    pub fn on_ordinary_movement(&mut self) -> Option<PeekRestoreMode> {
        if self.peek.active {
            let restore = PeekRestoreMode::Seek {
                yaw: self.peek.saved_yaw,
                pitch: self.peek.saved_pitch,
            };
            self.peek.clear();
            self.last_peek_restore = Some(restore);
            Some(restore)
        } else {
            None
        }
    }

    /// Special claim exit (`0x00424ab0 != 0`): if Ctrl-peek is active,
    /// restores saved yaw then pitch WITHOUT seek and clears the peek fields.
    fn finish_special_claim(&mut self) {
        self.walk_suppressed_this_tick = true;
        if self.peek.active {
            let restore = PeekRestoreMode::ImmediateNoSeek {
                yaw: self.peek.saved_yaw,
                pitch: self.peek.saved_pitch,
            };
            self.peek.clear();
            self.last_peek_restore = Some(restore);
        }
    }

    /// Run one GOB-to-party cursor-claim arbitration tick (`0x00425020`).
    ///
    /// Callers sample `self.reducer` first, then supply `build_snapshot` (which
    /// is ONLY invoked when uncached and not Escape-inhibited, guaranteeing
    /// cached frames issue zero ray casts or range checks!).
    pub fn resolve_tick<F>(&mut self, build_snapshot: F) -> FieldClaimDecision
    where
        F: FnOnce() -> FieldPickSnapshot,
    {
        self.walk_suppressed_this_tick = false;
        self.last_peek_restore = None;

        // 1. Escape inhibit returns early before checking or clearing the cache.
        if self.reducer.escape.is_inhibit_active() {
            return FieldClaimDecision::Inhibited;
        }

        // 2. Cached owner consumes without raycast, range check, or callback.
        if self.cached_owner.is_some() {
            let cleared_on_release = self.reducer.primary.is_retained_release()
                || self.reducer.examine.is_retained_release();
            if cleared_on_release {
                self.cached_owner = None;
            }
            self.finish_special_claim();
            return FieldClaimDecision::ConsumedCached { cleared_on_release };
        }

        // 3. Uncached: query projected hover + proximity candidates.
        let snapshot = build_snapshot();
        // 0x0064e060 marks the winning projected EVF selected BEFORE priority runs.
        self.selected_evf = snapshot.projected_evf.as_ref().map(|evf| evf.id);

        let primary_claim = self.reducer.primary.is_fresh_claim();
        let examine_claim = self.reducer.examine.is_fresh_claim();
        if !primary_claim && !examine_claim {
            return FieldClaimDecision::None;
        }

        // 4. Priority chain:
        //    (a) Projected Actor
        if let Some(actor) = snapshot.projected_actor.as_ref() {
            if actor.in_range {
                self.cached_owner = Some(CursorClaimOwner::Actor(actor.name.clone()));
                self.finish_special_claim();
                return FieldClaimDecision::Claimed(ClaimedAction::Actor {
                    name: actor.name.clone(),
                    function: actor.function.clone(),
                });
            }
            // Out-of-range projected actor falls through to GOB, and for
            // examine suppresses proximity actor because a projected actor
            // was hovered.
        } else if examine_claim {
            // (b) Proximity Actor (examine only, when no projected actor hovered)
            if let Some((name, function)) = snapshot.proximity.actor {
                self.cached_owner = Some(CursorClaimOwner::Actor(name.clone()));
                self.finish_special_claim();
                return FieldClaimDecision::Claimed(ClaimedAction::Actor { name, function });
            }
        }

        //    (c) Projected GOB, or the examine-only proximity GOB path on a cursor miss.
        if let Some(gob) = snapshot.projected_gob {
            if gob.in_range {
                if gob.admitted {
                    self.cached_owner = Some(CursorClaimOwner::Gob(gob.entity.clone()));
                    self.finish_special_claim();
                    return FieldClaimDecision::Claimed(ClaimedAction::Gob { entity: gob.entity });
                }
                // Post-range admission failure consumes WITHOUT cache write
                // and WITHOUT attempting EVF.
                self.finish_special_claim();
                return FieldClaimDecision::ConsumedGobAdmissionRejected;
            }
            // Range failure falls through to EVF.
        } else if examine_claim && let Some(entity) = snapshot.proximity.gob {
            self.cached_owner = Some(CursorClaimOwner::Gob(entity.clone()));
            self.finish_special_claim();
            return FieldClaimDecision::Claimed(ClaimedAction::Gob { entity });
        }

        //    (d) Projected Class-5 EVF
        if let Some(evf) = snapshot.projected_evf {
            if evf.admitted {
                self.cached_owner = Some(CursorClaimOwner::Evf(evf.id));
                self.finish_special_claim();
                return FieldClaimDecision::Claimed(ClaimedAction::Evf {
                    id: evf.id,
                    function: evf.function,
                });
            }
        } else if examine_claim && let Some((id, function)) = snapshot.proximity.evf {
            self.cached_owner = Some(CursorClaimOwner::Evf(id));
            self.finish_special_claim();
            return FieldClaimDecision::Claimed(ClaimedAction::Evf { id, function });
        }

        FieldClaimDecision::None
    }
}

/// A projected class-5 EVF needs a vertex within the leader's inclusive Y
/// tolerance and strictly inside the horizontal diameter.
pub(super) fn projected_evf_admitted(
    leader_pos: Vec3,
    leader_diameter: f32,
    vertices: &[Vec3],
) -> bool {
    evf_vertex_distances(leader_pos, leader_diameter, vertices.iter().copied())
        .next()
        .is_some()
}

pub(super) fn evf_vertex_distances(
    leader_pos: Vec3,
    leader_diameter: f32,
    vertices: impl Iterator<Item = Vec3>,
) -> impl Iterator<Item = f32> {
    vertices.filter_map(move |vertex| {
        let dy = (f64::from(vertex.y) - f64::from(leader_pos.y)).abs();
        if !(dy <= f64::from(leader_diameter)) {
            return None;
        }
        let distance = super::native_math::vector_length(Vec3::new(
            vertex.x - leader_pos.x,
            0.,
            vertex.z - leader_pos.z,
        ));
        (distance < leader_diameter).then_some(distance)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::scene::CoreEntity;

    fn dummy_entity(name: &str) -> ComRc<IEntity> {
        CoreEntity::create(name.to_string(), true)
    }

    #[test]
    fn ray_builder_matches_raster_scaling_and_unclamped_negative_coords() {
        let cam = Mat44::new_identity();
        // Matched 1280x720 and 2560x1440 center pixels produce identical center rays.
        let r1 = build_client_pick_ray((640, 360), (1280, 720), &cam, 5.0, 1000.0, 0.5).unwrap();
        let r2 = build_client_pick_ray((1280, 720), (2560, 1440), &cam, 5.0, 1000.0, 0.5).unwrap();
        assert!((r1.start.x - r2.start.x).abs() < 1e-6);
        assert!((r1.start.y - r2.start.y).abs() < 1e-6);
        assert!((r1.start.z - (-5.0)).abs() < 1e-6);
        assert!((r1.end.z - (-1000.0)).abs() < 1e-5);

        // Mismatched logical (640, 360) against physical 2560x1440 shifts to upper-left quadrant.
        let r_mismatch =
            build_client_pick_ray((640, 360), (2560, 1440), &cam, 5.0, 1000.0, 0.5).unwrap();
        assert!(r_mismatch.end.x < -100.0);
        assert!(r_mismatch.end.y > 100.0);

        // Unclamped negative (-128, 450) differs from clamped (0, 450).
        let r_neg =
            build_client_pick_ray((-128, 450), (1280, 720), &cam, 5.0, 1000.0, 0.5).unwrap();
        let r_zero = build_client_pick_ray((0, 450), (1280, 720), &cam, 5.0, 1000.0, 0.5).unwrap();
        assert!(r_neg.end.x < r_zero.end.x - 10.0);

        // Zero raster returns unavailable None.
        assert!(build_client_pick_ray((640, 360), (0, 720), &cam, 5.0, 1000.0, 0.5).is_none());
    }

    #[test]
    fn first_visited_wins_ties_for_segment_fraction() {
        let winner = pick_closest_first_visited([("first", 0.25_f32), ("second", 0.25_f32)]);
        assert_eq!(winner, Some(("first", 0.25)));
        let closer = pick_closest_first_visited([("far", 0.5_f32), ("near", 0.2_f32)]);
        assert_eq!(closer, Some(("near", 0.2)));
    }

    #[test]
    fn cached_owner_consumes_without_raycast_and_retained_examine_release_clears_gob() {
        let mut state = Pal4FieldClaimState::default();
        let gob_entity = dummy_entity("item001");
        state.peek.arm(1.2, 0.3);

        // Examine press + release leaves examine's retained release marker active for 100 ms.
        state.reducer.sample(false, true, false, 16);
        state.reducer.sample(false, true, false, 16);
        state.reducer.sample(false, false, false, 16);
        assert!(state.reducer.examine.is_retained_release());

        // Primary fresh claim (2 ticks) caches GOB while examine release is still <= 100 ms.
        state.reducer.sample(true, false, false, 16);
        let d1 = state.resolve_tick(FieldPickSnapshot::default);
        assert!(matches!(d1, FieldClaimDecision::None));

        state.reducer.sample(true, false, false, 16);
        let gob_clone = gob_entity.clone();
        let d2 = state.resolve_tick(|| FieldPickSnapshot {
            projected_gob: Some(ProjectedGobCandidate {
                entity: gob_clone,
                in_range: true,
                admitted: true,
            }),
            ..Default::default()
        });
        assert!(matches!(
            d2,
            FieldClaimDecision::Claimed(ClaimedAction::Gob { .. })
        ));
        assert!(state.cached_owner.is_some());
        assert!(state.walk_suppressed_this_tick);
        // Special claim restored peek without seek and cleared peek.
        assert!(!state.peek.active);
        assert_eq!(
            state.last_peek_restore,
            Some(PeekRestoreMode::ImmediateNoSeek {
                yaw: 1.2,
                pitch: 0.3
            })
        );

        // Next held-primary frame: cached path runs ZERO raycasts and the still-nonzero
        // examine release marker clears the newly cached GOB while still consuming the tick!
        state.reducer.sample(true, false, false, 16);
        let mut snapshot_called = false;
        let d3 = state.resolve_tick(|| {
            snapshot_called = true;
            FieldPickSnapshot::default()
        });
        assert!(!snapshot_called);
        assert!(matches!(
            d3,
            FieldClaimDecision::ConsumedCached {
                cleared_on_release: true
            }
        ));
        assert!(state.cached_owner.is_none());
        assert!(state.walk_suppressed_this_tick);
    }

    #[test]
    fn escape_inhibit_preserves_cache_and_does_not_consume() {
        let mut state = Pal4FieldClaimState::default();
        state.cached_owner = Some(CursorClaimOwner::Actor("npc01".to_string()));
        state.reducer.sample(false, false, true, 16);
        state.reducer.sample(false, false, true, 16);

        let d = state.resolve_tick(|| panic!("inhibited frame must not query"));
        assert!(matches!(d, FieldClaimDecision::Inhibited));
        assert!(state.cached_owner.is_some());
        assert!(!state.walk_suppressed_this_tick);
    }

    #[test]
    fn examine_held_through_escape_is_not_a_fresh_claim_after_release() {
        let mut state = Pal4FieldClaimState::default();
        for (examine, escape, claimed) in [
            (false, true, false),
            (true, true, false),
            (true, true, false),
            (true, false, false),
            (true, false, false),
            (false, false, false),
            (false, false, false),
            (true, false, false),
            (true, false, true),
        ] {
            state.reducer.sample(false, examine, escape, 120);
            let result = state.resolve_tick(|| FieldPickSnapshot {
                proximity: ProximityCandidates {
                    actor: Some(("nearby".into(), None)),
                    ..Default::default()
                },
                ..Default::default()
            });
            assert_eq!(result.consumes_tick(), claimed);
        }
    }

    #[test]
    fn fresh_examine_at_a_gob_cursor_miss_prefers_proximity_gob_over_projected_evf() {
        for (examine, projected_gob, expect_gob) in [
            (true, false, true),
            (false, false, false),
            (true, true, false),
        ] {
            let mut state = Pal4FieldClaimState::default();
            for _ in 0..2 {
                state.reducer.sample(!examine, examine, false, 16);
            }
            let decision = state.resolve_tick(|| FieldPickSnapshot {
                projected_gob: projected_gob.then(|| ProjectedGobCandidate {
                    entity: dummy_entity("out_of_range"),
                    in_range: false,
                    admitted: false,
                }),
                projected_evf: Some(ProjectedEvfCandidate {
                    id: 7,
                    admitted: true,
                    function: Some("evf_fn".into()),
                }),
                proximity: ProximityCandidates {
                    gob: Some(dummy_entity("nearby")),
                    ..Default::default()
                },
                ..Default::default()
            });
            assert!(decision.consumes_tick());
            if expect_gob {
                assert!(matches!(
                    decision,
                    FieldClaimDecision::Claimed(ClaimedAction::Gob { .. })
                ));
            } else {
                assert!(matches!(
                    decision,
                    FieldClaimDecision::Claimed(ClaimedAction::Evf { id: 7, .. })
                ));
            }
        }
    }

    #[test]
    fn proximity_evf_requires_fresh_examine_and_no_projected_class5_target() {
        for (examine, rejected_projected, gob, expected) in [
            (true, false, false, Some(5)),
            (false, false, false, None),
            (true, true, false, None),
            (true, false, true, Some(54)),
        ] {
            let mut state = Pal4FieldClaimState::default();
            for _ in 0..2 {
                state.reducer.sample(!examine, examine, false, 16);
            }
            let decision = state.resolve_tick(|| FieldPickSnapshot {
                projected_evf: rejected_projected.then_some(ProjectedEvfCandidate {
                    id: 7,
                    admitted: false,
                    function: None,
                }),
                proximity: ProximityCandidates {
                    evf: Some((5, None)),
                    gob: gob.then(|| dummy_entity("nearby")),
                    ..Default::default()
                },
                ..Default::default()
            });
            let owner = match decision {
                FieldClaimDecision::Claimed(ClaimedAction::Evf { id, .. }) => Some(id),
                FieldClaimDecision::Claimed(ClaimedAction::Gob { .. }) => Some(54),
                FieldClaimDecision::None => None,
                _ => panic!("unexpected field claim"),
            };
            assert_eq!(owner, expected);
        }
    }

    #[test]
    fn gob_post_range_rejection_consumes_without_cache_or_evf_fallback() {
        let mut state = Pal4FieldClaimState::default();
        let gob_entity = dummy_entity("locked_chest");
        state.reducer.sample(true, false, false, 16);
        state.reducer.sample(true, false, false, 16);

        let d = state.resolve_tick(|| FieldPickSnapshot {
            projected_gob: Some(ProjectedGobCandidate {
                entity: gob_entity,
                in_range: true,
                admitted: false,
            }),
            projected_evf: Some(ProjectedEvfCandidate {
                id: 7,
                admitted: true,
                function: Some("evf_fn".to_string()),
            }),
            ..Default::default()
        });
        assert!(matches!(
            d,
            FieldClaimDecision::ConsumedGobAdmissionRejected
        ));
        assert!(state.cached_owner.is_none());
        assert!(state.walk_suppressed_this_tick);
        // 0x0064e060 still marked the projected EVF selected before priority ran.
        assert_eq!(state.selected_evf, Some(7));
    }

    #[test]
    fn set_leader_preserves_reducer_and_peek_while_lock_player_resets_both() {
        let mut state = Pal4FieldClaimState::default();
        state.peek.arm(2.0, -0.4);
        state.aux_owner = Some(AuxFieldOwner::Leap);
        state.reducer.sample(true, false, false, 16);
        state.reducer.sample(true, false, false, 16);
        let d = state.resolve_tick(|| FieldPickSnapshot {
            projected_actor: Some(ProjectedActorCandidate {
                name: "npc01".to_string(),
                in_range: true,
                function: None, // No callback still caches & consumes.
            }),
            ..Default::default()
        });
        assert!(matches!(
            d,
            FieldClaimDecision::Claimed(ClaimedAction::Actor { .. })
        ));
        assert!(state.cached_owner.is_some());

        // Re-seed peek to verify set_leader preserves both peek and reducer durations.
        state.peek.arm(0.75, 0.25);
        state.on_set_leader();
        assert!(state.cached_owner.is_none());
        assert!(state.aux_owner.is_none());
        assert!(state.peek.active);

        // Next two held-primary samples continue to duration 2 and 3 (no new claim).
        state.reducer.sample(true, false, false, 16);
        assert_eq!(state.reducer.primary.duration_ticks, 2);
        assert!(matches!(
            state.resolve_tick(FieldPickSnapshot::default),
            FieldClaimDecision::None
        ));

        // Ordinary movement restores peek WITH seek.
        assert_eq!(
            state.on_ordinary_movement(),
            Some(PeekRestoreMode::Seek {
                yaw: 0.75,
                pitch: 0.25
            })
        );
        assert!(!state.peek.active);

        // lock_player clears cache, aux, peek, and resets reducer (0x00407760).
        state.cached_owner = Some(CursorClaimOwner::Evf(3));
        state.peek.arm(1.0, 0.1);
        state.on_lock_player();
        assert!(state.cached_owner.is_none());
        assert!(!state.peek.active);
        assert_eq!(state.reducer.primary.duration_ticks, 0);

        // Still-held primary misses first sample and re-claims on second sample.
        state.reducer.sample(true, false, false, 16);
        assert!(!state.reducer.primary.is_fresh_claim());
        state.reducer.sample(true, false, false, 16);
        assert!(state.reducer.primary.is_fresh_claim());
    }

    #[test]
    fn projected_evf_uses_a_height_valid_vertex_within_one_diameter() {
        let leader = Vec3::new(0., 0., 0.);
        let admits = |vertices: &[Vec3]| projected_evf_admitted(leader, 30., vertices);
        assert!(admits(&[Vec3::new(12., 30., 16.), Vec3::new(130., 0., 0.)]));
        assert!(!admits(&[Vec3::new(18., 0., 24.)]));
        assert!(!admits(&[Vec3::new(0., 31., 0.), Vec3::new(36., 0., 0.)]));
        assert!(!admits(&[]));
    }

    #[test]
    fn projected_evf_intersects_paired_ring_caps_and_closing_wall() {
        let vertices = [0., 2.]
            .into_iter()
            .flat_map(|y| {
                [(0., 0.), (0., 2.), (2., 2.), (2., 0.)].map(move |(x, z)| Vec3::new(x, y, z))
            })
            .collect::<Vec<_>>();
        let hit = |origin, direction| {
            let ray = ProjectedEvfRay::test_line(origin, direction);
            intersect_projected_evf(&ray, &vertices, 2, false, false)
        };
        assert_eq!(
            hit(Vec3::new(1., 3., 1.5), Vec3::new(0., -1., 0.)),
            Some(1.)
        );
        assert_eq!(
            hit(Vec3::new(1.5, 1., -1.), Vec3::new(0., 0., 1.)),
            Some(1.)
        );
        assert_eq!(hit(Vec3::new(3., 3., 1.5), Vec3::new(0., -1., 0.)), None);
    }

    #[test]
    fn projected_evf_strip_flags_and_polygon_use_authored_diagonals() {
        let a = Vec3::new(0., 0., 0.);
        let b = Vec3::new(2., 0., 0.);
        let c = Vec3::new(0., 2., 0.);
        let d = Vec3::new(2., 2., 4.);
        let ray = ProjectedEvfRay::test_line(Vec3::new(1., 1., 3.), Vec3::new(0., 0., 1.));
        assert_eq!(
            intersect_projected_evf(&ray, &[a, b, c, d], 0, false, false),
            Some(3.)
        );
        assert_eq!(
            intersect_projected_evf(&ray, &[a, b, c, d], 0, true, false),
            Some(1.)
        );
        assert_eq!(
            intersect_projected_evf(&ray, &[a, b, d, c], 1, false, false),
            Some(3.)
        );
    }

    #[test]
    fn projected_evf_near_tie_keeps_first_after_renderware_distance_rounding() {
        let origin = Vec3::new(0., 0., 0.);
        let direction = Vec3::new(0., 0., 1.);
        let hit = |z| {
            intersect_triangle_line_distance(
                &origin,
                &direction,
                &Vec3::new(-1., -1., z),
                &Vec3::new(1., -1., z),
                &Vec3::new(0., 1., z),
            )
            .unwrap()
        };
        assert_eq!(
            pick_closest_first_visited([(0, hit(92.65)), (1, hit(92.649))]).map(|(id, _)| id),
            Some(0)
        );
        assert_eq!(
            pick_closest_first_visited([(0, hit(92.65)), (1, hit(92.625))]).map(|(id, _)| id),
            Some(1)
        );
    }

    #[test]
    fn triangle_segment_and_evf_ray_intersections_return_exact_fractions_and_distances() {
        let cam = Mat44::new_identity();
        let seg = build_client_pick_ray((640, 360), (1280, 720), &cam, 5.0, 1000.0, 0.5).unwrap();
        // Triangle perpendicular to -Z at z = -104.5 -> fraction (104.5 - 5.0) / 995.0 = 0.1.
        let verts = [
            Vec3::new(-10.0, -10.0, -104.5),
            Vec3::new(10.0, -10.0, -104.5),
            Vec3::new(0.0, 10.0, -104.5),
        ];
        let t = intersect_triangles_segment(&seg, &verts, &[0, 1, 2]).unwrap();
        assert!((t - 0.1).abs() < 1e-5, "t={t}");

        let ray = ProjectedEvfRay::new(&seg, &cam);
        let d = intersect_triangle_line_distance(
            &ray.near,
            &ray.direction,
            &verts[0],
            &verts[1],
            &verts[2],
        )
        .unwrap();
        assert!((d - 99.5).abs() < 0.005, "d={d}");

        // Out-of-range actor falls through to GOB, and suppresses examine proximity actor.
        let mut state = Pal4FieldClaimState::default();
        let gob = dummy_entity("item001");
        state.reducer.sample(false, true, false, 16);
        state.reducer.sample(false, true, false, 16);
        let decision = state.resolve_tick(|| FieldPickSnapshot {
            projected_actor: Some(ProjectedActorCandidate {
                name: "far_npc".to_string(),
                in_range: false,
                function: Some("npc_talk".to_string()),
            }),
            projected_gob: Some(ProjectedGobCandidate {
                entity: gob.clone(),
                in_range: true,
                admitted: true,
            }),
            projected_evf: None,
            proximity: ProximityCandidates {
                actor: Some(("near_npc".to_string(), Some("near_talk".to_string()))),
                gob: None,
                evf: None,
            },
        });
        assert!(decision.consumes_tick());
        assert!(matches!(
            decision,
            FieldClaimDecision::Claimed(ClaimedAction::Gob { .. })
        ));
    }
}
