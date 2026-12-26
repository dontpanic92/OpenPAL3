//! PAL5/PAL5Q movement and camera queries over authored map collision.

use anyhow::{Context, Result, ensure};
use fileformats::pal5::{
    ctr::{CtrFile, GrassLeaf},
    mp::{CELL_WORLD_SIZE, MpPatch, PATCH_EDGE, PATCH_WORLD_SIZE},
    server_map::ServerMapFile,
};

use super::{
    asset_loader::{AssetLoader, MapBlock},
    terrain::BLOCK_WORLD_SIZE,
};

const RAY_BOTTOM: f32 = -65535.0;
const SCRIPT_PLACEMENT_RAY_TOP: f32 = 10_000.0;
const GROUND_MASK: u32 = 7;
const WALL_MASK: u32 = 6;
const CAMERA_MASK: u32 = 0x13;
const DISABLED_FACE: u32 = 0x8000_0000;
const DYNAMIC_FACE_MASK: u32 = 0x0ff0_0000;
const GROUND_RAY_Y_OFFSET: f32 = 20.0;
const MAX_STEP_DROP: f32 = 50.0;
const WALL_SPHERE_Y_OFFSET: f32 = 20.0;
const WALL_SPHERE_RADIUS: f32 = 5.0;
const WALL_FACING_DOT_THRESHOLD: f32 = -0.01;
const WALKABLE_CELL: u8 = 1 << 5;
const SERVER_MAP_DIVISOR: f32 = 20.0;
const POST_STEP_RAY_OFFSET: f32 = 10.0;
const MIN_SLOPE_NORMAL_Y: f32 = 0.6;
const INTO_SLOPE_DOT: f32 = -0.1;

pub struct GroundCollision {
    blocks: Vec<GroundBlock>,
}

struct GroundBlock {
    origin: [f32; 2],
    edge: usize,
    leaves: Vec<Option<GroundLeaf>>,
}

struct GroundLeaf {
    grid: Option<Grid>,
    faces: Vec<([[f32; 3]; 3], u32)>,
}

struct Grid {
    origin: [f32; 2],
    cols: usize,
    rows: usize,
    heights: Vec<f32>,
}

#[derive(Clone, Copy, Default)]
pub struct MovementBypass {
    pub actor: bool,
    pub global: bool,
}

#[derive(Clone, Copy)]
pub struct ActorFootprint {
    position: [f32; 3],
    axes: [[f32; 3]; 2],
    half_extents: [f32; 2],
}

impl ActorFootprint {
    const HALF_HEIGHT: f32 = 20.0;

    pub fn new(position: [f32; 3], axes: [[f32; 3]; 2], half_extents: [f32; 2]) -> Option<Self> {
        let [right, forward] = axes.map(|axis| {
            let length = dot3(axis, axis).sqrt();
            (length.is_finite() && length > 0.0).then(|| axis.map(|v| v / length))
        });
        Some(Self {
            position,
            axes: [right?, forward?],
            half_extents,
        })
    }

    fn separated_from(self, other: Self, other_center: [f32; 3]) -> bool {
        self.axes
            .into_iter()
            .zip(self.half_extents)
            .any(|(axis, extent)| {
                let center = dot3(axis, other_center);
                let reach = dot3(axis, other.axes[0]).abs() * other.half_extents[0]
                    + dot3(axis, other.axes[1]).abs() * other.half_extents[1];
                center - reach > extent || center + reach < -extent
            })
    }

    fn contact_normal(self, player: Self, candidate: [f32; 3]) -> Option<[f32; 3]> {
        let old = sub3(player.position, self.position);
        let next = sub3(candidate, self.position);
        let horizontal_dist_sq = |v: [f32; 3]| v[0] * v[0] + v[2] * v[2];
        if -next[1] > Self::HALF_HEIGHT * 2.0
            || horizontal_dist_sq(next) > horizontal_dist_sq(old)
            || self.separated_from(player, next)
            || player.separated_from(self, next.map(|v| -v))
        {
            return None;
        }
        let length = dot3(old, old).sqrt();
        Some(if length > 0.0 {
            old.map(|v| v / length)
        } else {
            old
        })
    }
}

#[derive(Clone, Copy, Default)]
pub struct ActorContacts<'a> {
    pub player: Option<ActorFootprint>,
    pub npcs: &'a [ActorFootprint],
}

impl ActorContacts<'_> {
    fn normal(self, candidate: [f32; 3]) -> Option<[f32; 3]> {
        let player = self.player?;
        self.npcs
            .iter()
            .find_map(|npc| npc.contact_normal(player, candidate))
    }
}

#[derive(Default)]
pub struct DirectionalMovement {
    side_pref: bool,
    retry_anchor: Option<RetryAnchor>,
}

struct RetryAnchor {
    pos: [f32; 3],
    dir: [f32; 3],
    elapsed: f32,
}

impl DirectionalMovement {
    pub fn stop(&mut self) {
        self.retry_anchor = None;
    }

    fn can_retry(&mut self, pos: [f32; 3], dir: [f32; 3], dt: f32) -> bool {
        // The directional action rearms after moving five units or changing input direction.
        if let Some(anchor) = &mut self.retry_anchor {
            let delta = sub3(pos, anchor.pos);
            let turn = sub3(dir, anchor.dir);
            if dot3(delta, delta) <= 25.0 && turn[0].abs() + turn[2].abs() <= 0.1 {
                anchor.elapsed += dt;
                return anchor.elapsed <= 0.2;
            }
        }
        self.retry_anchor = Some(RetryAnchor {
            pos,
            dir,
            elapsed: 0.0,
        });
        true
    }
}

#[derive(Clone, Copy)]
struct GroundHit {
    y: f32,
    face: [[f32; 3]; 3],
}

impl GroundCollision {
    pub(super) fn load(loader: &AssetLoader, map: &str, blocks: &[MapBlock]) -> Result<Self> {
        ensure!(
            !blocks.is_empty(),
            "map {map} has no terrain blocks for collision"
        );
        let blocks = blocks
            .iter()
            .map(|block| {
                let path = format!("/Map/{map}/{map}_{}_{}.ctr", block.row, block.col);
                let load = || {
                    let ctr = CtrFile::read(&loader.read_file(&path)?)?;
                    GroundBlock::new(
                        [
                            block.row as f32 * BLOCK_WORLD_SIZE,
                            block.col as f32 * BLOCK_WORLD_SIZE,
                        ],
                        ctr,
                        &block.mp.patches,
                    )
                };
                load().with_context(|| format!("loading ground collision {path}"))
            })
            .collect::<Result<_>>()?;
        Ok(Self { blocks })
    }

    pub fn scripted_placement_height(&self, x: f32, z: f32) -> f32 {
        self.height_at(x, z, SCRIPT_PLACEMENT_RAY_TOP)
            .unwrap_or(0.0)
    }

    pub fn scripted_arrival_query_height(
        &self,
        x: f32,
        z: f32,
        ray_top: f32,
        server_map: Option<&ServerMapFile>,
    ) -> f32 {
        self.height_at_with_server_map(x, z, ray_top, server_map)
            .unwrap_or(0.0)
    }

    pub fn height_at_with_server_map(
        &self,
        x: f32,
        z: f32,
        ray_top: f32,
        server_map: Option<&ServerMapFile>,
    ) -> Option<f32> {
        server_map_allows_step(server_map, [x, z])
            .then(|| self.height_at(x, z, ray_top))
            .flatten()
    }

    pub fn scripted_walk_arrival_height(
        &self,
        x: f32,
        z: f32,
        current_y: f32,
        game: crate::GameType,
    ) -> f32 {
        let prequel = game == crate::GameType::PAL5Q;
        let ray_offset = if prequel {
            SCRIPT_PLACEMENT_RAY_TOP
        } else {
            GROUND_RAY_Y_OFFSET
        };
        let Some(y) = self.height_at(x, z, current_y + ray_offset) else {
            return current_y;
        };
        if prequel && (y as i32).abs_diff(current_y as i32) > 10 {
            return current_y;
        }
        y
    }

    /// Highest eligible front-face intersection along the retail vertical segment.
    pub fn height_at(&self, x: f32, z: f32, ray_top: f32) -> Option<f32> {
        self.ground_hit(x, z, ray_top).map(|hit| hit.y)
    }

    /// Constrain the eye along the look-to-eye segment and report any sphere contact.
    pub fn clear_camera_eye(
        &self,
        look: [f32; 3],
        eye: [f32; 3],
        near_clip: f32,
        recover_distance: impl FnOnce(f32) -> f32,
    ) -> ([f32; 3], bool) {
        let delta = sub3(eye, look);
        let requested = dot3(delta, delta).sqrt();
        if !requested.is_finite() || requested <= 10. || !near_clip.is_finite() || near_clip <= 0. {
            return (eye, false);
        }
        let dir = delta.map(|d| d / requested);
        let at = |distance| std::array::from_fn(|i| look[i] + dir[i] * distance);
        let available = self.camera_ray_distance(look, eye).unwrap_or(requested);
        let limit = recover_distance(available).clamp(10., available.max(10.));
        let mut clear = limit;
        let radius = near_clip * 1.5;
        let mut sphere_contact = false;

        while clear - 10. > 1. {
            let Some((normal, distance)) = self.camera_sphere_hit(at(clear), radius) else {
                break;
            };
            sphere_contact = true;
            let penetration = radius - distance;
            if penetration <= 0.1 {
                break;
            }
            let alignment = dot3(normal, dir).abs();
            clear = if alignment > 0.001 {
                (clear - penetration / alignment).max(10.)
            } else {
                (10. + clear) * 0.5
            };
        }
        let mut step = (limit - clear) * 0.5;
        while step > 0.1 {
            if self.camera_sphere_hit(at(clear + step), radius).is_some() {
                sphere_contact = true;
                step *= 0.5;
            } else {
                clear += step;
                if limit - clear < 0.1 {
                    break;
                }
            }
        }
        (at(clear), sphere_contact)
    }

    fn camera_ray_distance(&self, from: [f32; 3], to: [f32; 3]) -> Option<f32> {
        let delta = sub3(to, from);
        let length = dot3(delta, delta).sqrt();
        if !from.into_iter().chain(to).all(f32::is_finite) || !length.is_finite() || length == 0. {
            return None;
        }
        self.blocks
            .iter()
            .filter_map(|block| {
                block.segment_hit(from, to, CAMERA_MASK, |flags| {
                    flags & DYNAMIC_FACE_MASK == 0
                })
            })
            .map(|(fraction, _)| fraction * length)
            .filter(|&distance| length - distance > 0.0001)
            .min_by(f32::total_cmp)
    }

    fn camera_sphere_hit(&self, center: [f32; 3], radius: f32) -> Option<([f32; 3], f32)> {
        if !center.into_iter().all(f32::is_finite) || !radius.is_finite() || radius <= 0.0 {
            return None;
        }
        self.blocks
            .iter()
            .filter_map(|block| {
                block.sphere_hit(center, radius, CAMERA_MASK, |face| {
                    let (normal, _, distance_sq) = sphere_triangle_hit(center, radius, face)?;
                    let distance = distance_sq.sqrt();
                    (distance < radius).then_some((normal, distance))
                })
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    fn ground_hit(&self, x: f32, z: f32, ray_top: f32) -> Option<GroundHit> {
        if ![x, z, ray_top].into_iter().all(f32::is_finite) || ray_top < RAY_BOTTOM {
            return None;
        }
        self.blocks
            .iter()
            .filter_map(|block| block.ground_hit(x, z, ray_top))
            .reduce(|a, b| if b.y > a.y { b } else { a })
    }

    /// Nearest blocking wall-triangle normal (`flags & 6`) intersecting the sphere.
    pub fn sphere_wall_hit(
        &self,
        center: [f32; 3],
        radius: f32,
        move_dir: [f32; 3],
    ) -> Option<[f32; 3]> {
        if !center.into_iter().all(f32::is_finite)
            || !move_dir.into_iter().all(f32::is_finite)
            || !radius.is_finite()
            || radius <= 0.0
        {
            return None;
        }
        let mut best: Option<([f32; 3], f32)> = None;
        for block in &self.blocks {
            if let Some((normal, dist)) = block.sphere_hit(center, radius, WALL_MASK, |face| {
                let (normal, plane_distance, _) = sphere_triangle_hit(center, radius, face)?;
                (dot3(move_dir, normal) < WALL_FACING_DOT_THRESHOLD)
                    .then_some((normal, plane_distance))
            }) && best.is_none_or(|(_, prior)| dist < prior)
            {
                best = Some((normal, dist));
            }
        }
        best.map(|(normal, _)| normal)
    }

    pub fn resolve_directional_step(
        &self,
        current: [f32; 3],
        delta_xz: [f32; 2],
        dt: f32,
        movement: &mut DirectionalMovement,
        server_map: Option<&ServerMapFile>,
        bypass: MovementBypass,
        contacts: ActorContacts<'_>,
    ) -> Option<[f32; 3]> {
        let [dx, dz] = delta_xz;
        let step_dist = dx.hypot(dz);
        if !current.into_iter().all(f32::is_finite)
            || !step_dist.is_finite()
            || step_dist <= 1e-6
            || !dt.is_finite()
            || dt <= 0.0
        {
            return None;
        }
        let dir = [dx / step_dist, 0.0, dz / step_dist];
        let can_retry = movement.can_retry(current, dir, dt);
        self.resolve_player_step(
            current,
            delta_xz,
            can_retry.then_some(&mut movement.side_pref),
            server_map,
            bypass,
            contacts,
        )
    }

    pub fn resolve_scripted_player_step(
        &self,
        current: [f32; 3],
        delta_xz: [f32; 2],
        side_preference: &mut bool,
        server_map: Option<&ServerMapFile>,
        contacts: ActorContacts<'_>,
    ) -> Option<[f32; 3]> {
        self.resolve_player_step(
            current,
            delta_xz,
            Some(side_preference),
            server_map,
            Default::default(),
            contacts,
        )
    }

    fn resolve_player_step(
        &self,
        current: [f32; 3],
        delta_xz: [f32; 2],
        retry_side: Option<&mut bool>,
        server_map: Option<&ServerMapFile>,
        bypass: MovementBypass,
        contacts: ActorContacts<'_>,
    ) -> Option<[f32; 3]> {
        let [dx, dz] = delta_xz;
        let step_dist = dx.hypot(dz);
        if !current.into_iter().all(f32::is_finite) || !step_dist.is_finite() || step_dist <= 1e-6 {
            return None;
        }
        let dir = [dx / step_dist, 0.0, dz / step_dist];
        let check = |xz: [f32; 2]| {
            let terrain = self.check_directional_step(current, xz, server_map, bypass);
            if matches!(terrain, StepCheck::Clear(_))
                && !bypass.actor
                && let Some(normal) = contacts.normal([xz[0], current[1], xz[1]])
            {
                return StepCheck::WallBlocked(normal);
            }
            terrain
        };
        let xz = [current[0] + dx, current[2] + dz];
        let accepted = match check(xz) {
            StepCheck::Clear(y) => [xz[0], y, xz[1]],
            StepCheck::Blocked => return None,
            blocked => retry_step(current, dir, step_dist, retry_side?, blocked, check)?,
        };
        self.finish_directional_step(accepted, dir, bypass.global)
    }

    fn check_directional_step(
        &self,
        current: [f32; 3],
        xz: [f32; 2],
        server_map: Option<&ServerMapFile>,
        bypass: MovementBypass,
    ) -> StepCheck {
        let edge = |dir| {
            let blocked = blocked_neighbor_mask(server_map, [current[0], current[2]]);
            edge_retry_direction(dir, blocked).map_or(StepCheck::Blocked, StepCheck::EdgeBlocked)
        };
        if !bypass.actor && !bypass.global {
            let top = current[1] + GROUND_RAY_Y_OFFSET;
            let from = [current[0], top, current[2]];
            let to = [xz[0], top, xz[1]];
            if let Some((_, normal)) = self
                .blocks
                .iter()
                .filter_map(|block| block.segment_hit(from, to, WALL_MASK, |_| true))
                .min_by(|a, b| a.0.total_cmp(&b.0))
            {
                return StepCheck::WallBlocked(normal);
            }
            if !server_map_allows_step(server_map, xz) {
                return edge(step_direction(current, xz));
            }
        }
        self.check_ground_step(current, xz, bypass.global, edge)
    }

    fn finish_directional_step(
        &self,
        pos: [f32; 3],
        dir: [f32; 3],
        global_bypass: bool,
    ) -> Option<[f32; 3]> {
        if let Some(hit) = self.ground_hit(pos[0], pos[2], pos[1] + POST_STEP_RAY_OFFSET) {
            let [a, b, c] = hit.face;
            let normal = cross3(sub3(b, a), sub3(c, a));
            let normal_y = normal[1] / dot3(normal, normal).sqrt();
            let xz_len = normal[0].hypot(normal[2]);
            if !global_bypass
                && normal_y < MIN_SLOPE_NORMAL_Y
                && xz_len > 0.0
                && dot3(dir, normal) / xz_len < INTO_SLOPE_DOT
            {
                return None;
            }
        }
        Some(pos)
    }

    /// Retail NPC patrol step resolver with 3-retry off-axis collision recovery
    /// (`Pal5Q 0x7c22b9..0x7c2470`, `0x7c6900`, `0x7c76d0`; `Pal5 0x7bac96`, `0x7bfbb0`).
    pub fn resolve_npc_step(
        &self,
        current: [f32; 3],
        target_xz: [f32; 2],
        step_dist: f32,
        side_pref: &mut bool,
    ) -> Option<[f32; 3]> {
        if !current.into_iter().all(f32::is_finite)
            || !target_xz.into_iter().all(f32::is_finite)
            || !step_dist.is_finite()
            || step_dist <= 0.0
        {
            return None;
        }
        let dx = target_xz[0] - current[0];
        let dz = target_xz[1] - current[2];
        let len = dx.hypot(dz);
        if len <= 1e-6 {
            return None;
        }
        let move_dir = [dx / len, 0.0, dz / len];
        let check = |xz| {
            self.check_ground_step(current, xz, false, |dir| {
                StepCheck::EdgeBlocked(octant_cardinal(dir))
            })
        };
        let direct_xz = step_xz(current, move_dir, step_dist);
        match check(direct_xz) {
            StepCheck::Clear(y) => Some([direct_xz[0], y, direct_xz[1]]),
            StepCheck::Blocked => None,
            blocked => retry_step(current, move_dir, step_dist, side_pref, blocked, check),
        }
    }

    fn check_ground_step(
        &self,
        current: [f32; 3],
        next_xz: [f32; 2],
        global_bypass: bool,
        on_ground_miss: impl FnOnce([f32; 3]) -> StepCheck,
    ) -> StepCheck {
        let step_dir = step_direction(current, next_xz);
        let Some(out_y) = self.height_at(next_xz[0], next_xz[1], current[1] + GROUND_RAY_Y_OFFSET)
        else {
            return on_ground_miss(step_dir);
        };
        if current[1] - out_y >= MAX_STEP_DROP {
            return StepCheck::Blocked;
        }
        let sphere_center = [next_xz[0], out_y + WALL_SPHERE_Y_OFFSET, next_xz[1]];
        if !global_bypass
            && let Some(normal) = self.sphere_wall_hit(sphere_center, WALL_SPHERE_RADIUS, step_dir)
        {
            return StepCheck::WallBlocked(normal);
        }
        StepCheck::Clear(out_y)
    }
}

fn server_map_allows_step(map: Option<&ServerMapFile>, xz: [f32; 2]) -> bool {
    let Some(map) = map else { return true };
    server_map_cell(map, xz)
        .and_then(|[x, z]| map.cell_flags(x, z))
        .is_none_or(|flags| flags & WALKABLE_CELL != 0)
}

fn server_map_cell(map: &ServerMapFile, xz: [f32; 2]) -> Option<[u32; 2]> {
    let [x, z] = xz.map(|coord| (coord / SERVER_MAP_DIVISOR * map.field_0c as f32).trunc());
    ((0.0..map.width as f32).contains(&x) && (0.0..map.height as f32).contains(&z))
        .then_some([x as u32, z as u32])
}

fn blocked_neighbor_mask(map: Option<&ServerMapFile>, current_xz: [f32; 2]) -> u16 {
    let Some(map) = map else { return 0 };
    let Some([x, z]) = server_map_cell(map, current_xz) else {
        return 0;
    };
    if x < 2 || z < 2 || x >= map.width.saturating_sub(2) || z >= map.height.saturating_sub(2) {
        return 0;
    }
    let blocked = |dx, dz| {
        x.checked_add_signed(dx)
            .zip(z.checked_add_signed(dz))
            .and_then(|(x, z)| map.cell_flags(x, z))
            .is_some_and(|flags| flags & WALKABLE_CELL == 0)
    };
    let mut mask = 0;
    for (bit, (dx, dz)) in (-1..=1)
        .flat_map(|dz| (-1..=1).map(move |dx| (dx, dz)))
        .enumerate()
    {
        if blocked(dx, dz) {
            mask |= 1 << bit;
        }
    }
    // A blocked cell two steps away also closes the corresponding cardinal.
    for (bit, dx, dz) in [(1, 0, -2), (3, -2, 0), (5, 2, 0), (7, 0, 2)] {
        if blocked(dx, dz) {
            mask |= 1 << bit;
        }
    }
    mask
}

fn edge_retry_direction(dir: [f32; 3], blocked: u16) -> Option<[f32; 3]> {
    const POS_X: [f32; 3] = [1., 0., 0.];
    const NEG_X: [f32; 3] = [-1., 0., 0.];
    const POS_Z: [f32; 3] = [0., 0., 1.];
    const NEG_Z: [f32; 3] = [0., 0., -1.];
    // For each octant, retail selects the first clear stencil bit. Some
    // alternatives deliberately test a diagonal rather than the output axis.
    let choices: &[(u32, [f32; 3])] = match direction_octant(dir) {
        0 => &[(7, POS_Z), (5, POS_X), (6, NEG_X), (2, NEG_Z)],
        1 => &[(5, POS_X), (7, POS_Z), (2, NEG_Z), (6, NEG_X)],
        2 => &[(5, POS_X), (0, NEG_Z), (8, POS_Z)],
        3 => &[(0, NEG_Z), (5, POS_X), (8, POS_Z)],
        4 => &[(0, NEG_Z), (3, NEG_X), (2, POS_X), (6, POS_Z)],
        5 => &[(3, NEG_X), (0, NEG_Z), (6, POS_Z), (2, POS_X)],
        6 => &[(3, NEG_X), (7, POS_Z), (0, NEG_Z), (8, POS_X)],
        _ => &[(7, POS_Z), (3, NEG_X), (8, POS_X), (0, NEG_Z)],
    };
    choices
        .iter()
        .find_map(|&(bit, dir)| (blocked & (1 << bit) == 0).then_some(dir))
}

fn step_direction(current: [f32; 3], xz: [f32; 2]) -> [f32; 3] {
    let dx = xz[0] - current[0];
    let dz = xz[1] - current[2];
    let len = dx.hypot(dz);
    if len > 1e-6 {
        [dx / len, 0.0, dz / len]
    } else {
        [0.0; 3]
    }
}

fn step_xz(pos: [f32; 3], dir: [f32; 3], dist: f32) -> [f32; 2] {
    [pos[0] + dir[0] * dist, pos[2] + dir[2] * dist]
}

fn retry_step(
    current: [f32; 3],
    move_dir: [f32; 3],
    step_dist: f32,
    side_pref: &mut bool,
    blocked: StepCheck,
    check: impl Fn([f32; 2]) -> StepCheck,
) -> Option<[f32; 3]> {
    let first = match blocked {
        StepCheck::WallBlocked(normal) => (AltMode::WallSlide, normal),
        StepCheck::EdgeBlocked(dir) => (AltMode::CardinalEdge, dir),
        _ => return None,
    };
    let perp_ref = if *side_pref {
        move_dir
    } else {
        [-move_dir[0], 0.0, -move_dir[2]]
    };
    let opp_ref = [-perp_ref[0], 0.0, -perp_ref[2]];
    for (index, (mode, reference)) in [
        first,
        (AltMode::WallSlide, perp_ref),
        (AltMode::WallSlide, opp_ref),
    ]
    .into_iter()
    .enumerate()
    {
        match try_alt_step(current, move_dir, step_dist, reference, mode, &check) {
            AltStepOutcome::Clear(pos) => {
                if index == 2 {
                    *side_pref = !*side_pref;
                }
                return Some(pos);
            }
            AltStepOutcome::Blocked => return None,
            AltStepOutcome::Retryable => {}
        }
    }
    None
}

fn try_alt_step(
    current: [f32; 3],
    move_dir: [f32; 3],
    step_dist: f32,
    ref_vec: [f32; 3],
    mode: AltMode,
    check: impl Fn([f32; 2]) -> StepCheck,
) -> AltStepOutcome {
    let (dir_x, dir_z, dot) = match mode {
        AltMode::WallSlide => {
            let n_len = ref_vec[0].hypot(ref_vec[2]);
            if n_len <= 1e-6 {
                return AltStepOutcome::Retryable;
            }
            let nx = ref_vec[0] / n_len;
            let nz = ref_vec[2] / n_len;
            // (0, 1, 0) x (nx, 0, nz) = (nz, 0, -nx)
            let (mut tx, mut tz) = (nz, -nx);
            let mut dot = tx * move_dir[0] + tz * move_dir[2];
            if dot < 0.0 {
                tx = -tx;
                tz = -tz;
                dot = -dot;
            }
            (tx, tz, dot)
        }
        AltMode::CardinalEdge => {
            let dot = (ref_vec[0] * move_dir[0] + ref_vec[2] * move_dir[2]).abs();
            (ref_vec[0], ref_vec[2], dot)
        }
    };
    let scale = (dot * 0.9).max(0.2);
    let alt_xz = [
        current[0] + dir_x * scale * step_dist,
        current[2] + dir_z * scale * step_dist,
    ];
    match check(alt_xz) {
        StepCheck::Clear(y) => AltStepOutcome::Clear([alt_xz[0], y, alt_xz[1]]),
        StepCheck::Blocked => AltStepOutcome::Blocked,
        StepCheck::WallBlocked(_) | StepCheck::EdgeBlocked(_) => AltStepOutcome::Retryable,
    }
}

enum StepCheck {
    Clear(f32),
    Blocked,
    WallBlocked([f32; 3]),
    EdgeBlocked([f32; 3]),
}

#[derive(Clone, Copy)]
enum AltMode {
    WallSlide,
    CardinalEdge,
}

enum AltStepOutcome {
    Clear([f32; 3]),
    Blocked,
    Retryable,
}

impl GroundBlock {
    fn new(origin: [f32; 2], ctr: CtrFile, patches: &[MpPatch]) -> Result<Self> {
        let edge = 1 << ctr.depth;
        let mut leaves: Vec<_> = (0..edge * edge).map(|_| None).collect();
        for leaf in ctr.leaves {
            let patch_origin = [
                origin[0] + leaf.patch_x as f32 * PATCH_WORLD_SIZE,
                origin[1] + leaf.patch_z as f32 * PATCH_WORLD_SIZE,
            ];
            let patch = if leaf.patch_x >= 0 && leaf.patch_z >= 0 {
                patches.iter().find(|p| [p.min_x, p.min_z] == patch_origin)
            } else {
                None
            };
            let grid = Grid::new(&leaf, patch)?;
            let mut faces = Vec::new();
            for triangle in leaf.triangles {
                let flags = (triangle.color & 0xff00_ffff) | ((triangle.color & 0x00ff_0000) >> 4);
                if flags & (GROUND_MASK | CAMERA_MASK) == 0 || flags & DISABLED_FACE != 0 {
                    continue;
                }
                let vertex = |index: u16| -> Result<_> {
                    if flags & 1 == 0 {
                        return leaf
                            .vertices
                            .get(index as usize)
                            .copied()
                            .context("out-of-range collision vertex");
                    }
                    let patch =
                        patch.context("collision face has no corresponding terrain patch")?;
                    let index = index as usize;
                    Ok([
                        patch.min_x + (index % PATCH_EDGE) as f32 * CELL_WORLD_SIZE,
                        *patch
                            .heights
                            .get(index)
                            .context("out-of-range terrain collision vertex")?,
                        patch.min_z + (index / PATCH_EDGE) as f32 * CELL_WORLD_SIZE,
                    ])
                };
                let [a, b, c] = triangle.indices;
                let face = [vertex(a)?, vertex(b)?, vertex(c)?];
                faces.push((face, flags));
            }
            if grid.is_some() || !faces.is_empty() {
                leaves[leaf.tile_z as usize * edge + leaf.tile_x as usize] =
                    Some(GroundLeaf { grid, faces });
            }
        }
        Ok(Self {
            origin,
            edge,
            leaves,
        })
    }

    fn ground_hit(&self, x: f32, z: f32, ray_top: f32) -> Option<GroundHit> {
        let span = BLOCK_WORLD_SIZE / self.edge as f32;
        let tiles = |value: f32, origin: f32| {
            let coord = (value - origin) / span;
            let last = self.edge as i32 - 1;
            (coord.ceil() as i32).saturating_sub(1).max(0)..=(coord.floor() as i32).min(last)
        };
        let mut best = None;
        for row in tiles(z, self.origin[1]) {
            for col in tiles(x, self.origin[0]) {
                let Some(leaf) = &self.leaves[row as usize * self.edge + col as usize] else {
                    continue;
                };
                let grid = leaf
                    .grid
                    .iter()
                    .flat_map(|grid| grid.faces_at(x, z))
                    .flatten();
                let faces = leaf
                    .faces
                    .iter()
                    .filter_map(|&(face, flags)| (flags & GROUND_MASK != 0).then_some(face));
                for face in grid.chain(faces) {
                    if let Some(y) = face_height(face, x, z)
                        && (RAY_BOTTOM..=ray_top).contains(&y)
                        && best.is_none_or(|prior: GroundHit| y > prior.y)
                    {
                        best = Some(GroundHit { y, face });
                    }
                }
            }
        }
        best
    }

    fn segment_hit(
        &self,
        from: [f32; 3],
        to: [f32; 3],
        mask: u32,
        include: impl Fn(u32) -> bool,
    ) -> Option<(f32, [f32; 3])> {
        let span = BLOCK_WORLD_SIZE / self.edge as f32;
        let tiles = |a: f32, b: f32, origin: f32| {
            let min = ((a.min(b) - origin) / span).ceil() as i32;
            let max = ((a.max(b) - origin) / span).floor() as i32;
            min.saturating_sub(1).max(0)..=max.min(self.edge as i32 - 1)
        };
        let dir = sub3(to, from);
        let mut best = None;
        for row in tiles(from[2], to[2], self.origin[1]) {
            for col in tiles(from[0], to[0], self.origin[0]) {
                let Some(leaf) = &self.leaves[row as usize * self.edge + col as usize] else {
                    continue;
                };
                for &(face, flags) in &leaf.faces {
                    if flags & mask != 0
                        && include(flags)
                        && let Some(hit) = segment_face_hit(from, dir, face)
                        && best.is_none_or(|(t, _)| hit.0 < t)
                    {
                        best = Some(hit);
                    }
                }
            }
        }
        best
    }

    fn sphere_hit(
        &self,
        center: [f32; 3],
        radius: f32,
        mask: u32,
        hit_face: impl Fn([[f32; 3]; 3]) -> Option<([f32; 3], f32)>,
    ) -> Option<([f32; 3], f32)> {
        let span = BLOCK_WORLD_SIZE / self.edge as f32;
        let last = self.edge as i32 - 1;
        let range = |value: f32, origin: f32| {
            let min = (((value - radius) - origin) / span).floor() as i32;
            let max = (((value + radius) - origin) / span).floor() as i32;
            min.max(0)..=max.min(last)
        };
        let mut best: Option<([f32; 3], f32)> = None;
        for row in range(center[2], self.origin[1]) {
            for col in range(center[0], self.origin[0]) {
                let Some(leaf) = &self.leaves[row as usize * self.edge + col as usize] else {
                    continue;
                };
                for &(face, flags) in &leaf.faces {
                    if flags & mask == 0 || flags & DYNAMIC_FACE_MASK != 0 {
                        continue;
                    }
                    let Some((normal, dist)) = hit_face(face) else {
                        continue;
                    };
                    if best.is_none_or(|(_, prior)| dist < prior) {
                        best = Some((normal, dist));
                    }
                }
            }
        }
        best
    }
}

impl Grid {
    fn new(leaf: &GrassLeaf, patch: Option<&MpPatch>) -> Result<Option<Self>> {
        if leaf.density.is_empty() || leaf.patch_x < 0 || leaf.patch_z < 0 {
            return Ok(None);
        }
        let [left, top, right, bottom] = leaf.g;
        ensure!(
            0 <= left
                && left <= right
                && right < PATCH_EDGE as i32 - 1
                && 0 <= top
                && top <= bottom
                && bottom < PATCH_EDGE as i32 - 1,
            "invalid collision grid rectangle {:?}",
            leaf.g
        );
        let (cols, rows) = ((right - left + 1) as usize, (bottom - top + 1) as usize);
        ensure!(
            leaf.density.len() == cols * rows,
            "invalid collision grid cell count"
        );
        let patch = patch.context("collision grid has no corresponding terrain patch")?;
        let heights = (top as usize..=bottom as usize + 1)
            .flat_map(|row| {
                (left as usize..=right as usize + 1)
                    .map(move |col| patch.heights[row * PATCH_EDGE + col])
            })
            .collect();
        Ok(Some(Self {
            origin: [
                patch.min_x + left as f32 * CELL_WORLD_SIZE,
                patch.min_z + top as f32 * CELL_WORLD_SIZE,
            ],
            cols,
            rows,
            heights,
        }))
    }

    fn faces_at(&self, x: f32, z: f32) -> Option<[[[f32; 3]; 3]; 2]> {
        let col = (x - self.origin[0]) / CELL_WORLD_SIZE;
        let row = (z - self.origin[1]) / CELL_WORLD_SIZE;
        if !(0.0..=self.cols as f32).contains(&col) || !(0.0..=self.rows as f32).contains(&row) {
            return None;
        }
        let col = (col as usize).min(self.cols - 1);
        let row = (row as usize).min(self.rows - 1);
        let vertex = |col: usize, row: usize| {
            [
                self.origin[0] + col as f32 * CELL_WORLD_SIZE,
                self.heights[row * (self.cols + 1) + col],
                self.origin[1] + row as f32 * CELL_WORLD_SIZE,
            ]
        };
        let (tl, bl, tr, br) = (
            vertex(col, row),
            vertex(col, row + 1),
            vertex(col + 1, row),
            vertex(col + 1, row + 1),
        );
        Some([[tl, bl, tr], [tr, bl, br]])
    }
}

fn face_height([a, b, c]: [[f32; 3]; 3], x: f32, z: f32) -> Option<f32> {
    let (ux, uz) = (b[0] - a[0], b[2] - a[2]);
    let (vx, vz) = (c[0] - a[0], c[2] - a[2]);
    let det = ux * vz - uz * vx;
    if det >= -1e-8 {
        return None;
    }
    let (dx, dz) = (x - a[0], z - a[2]);
    let u = (dx * vz - dz * vx) / det;
    let v = (ux * dz - uz * dx) / det;
    // Retail expands the triangle edge tests by 1e-5 of the determinant.
    (u >= -1e-5 && v >= -1e-5 && u + v <= 1.0 + 1e-5)
        .then(|| a[1] + u * (b[1] - a[1]) + v * (c[1] - a[1]))
}

fn segment_face_hit(
    from: [f32; 3],
    dir: [f32; 3],
    [a, b, c]: [[f32; 3]; 3],
) -> Option<(f32, [f32; 3])> {
    let ab = sub3(b, a);
    let ac = sub3(c, a);
    let p = cross3(dir, ac);
    let det = dot3(ab, p);
    if det <= 1e-8 {
        return None;
    }
    let delta = sub3(from, a);
    let u = dot3(delta, p) / det;
    let q = cross3(delta, ab);
    let v = dot3(dir, q) / det;
    let t = dot3(ac, q) / det;
    (u >= -1e-5 && v >= -1e-5 && u + v <= 1.0 + 1e-5 && (0.0..=1.0).contains(&t))
        .then(|| (t, cross3(ab, ac)))
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn closest_point_on_triangle(p: [f32; 3], [a, b, c]: [[f32; 3]; 3]) -> [f32; 3] {
    let ab = sub3(b, a);
    let ac = sub3(c, a);
    let ap = sub3(p, a);
    let d1 = dot3(ab, ap);
    let d2 = dot3(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = sub3(p, b);
    let d3 = dot3(ab, bp);
    let d4 = dot3(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return [a[0] + v * ab[0], a[1] + v * ab[1], a[2] + v * ab[2]];
    }

    let cp = sub3(p, c);
    let d5 = dot3(ab, cp);
    let d6 = dot3(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return [a[0] + w * ac[0], a[1] + w * ac[1], a[2] + w * ac[2]];
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        let bc = sub3(c, b);
        return [b[0] + w * bc[0], b[1] + w * bc[1], b[2] + w * bc[2]];
    }

    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    [
        a[0] + ab[0] * v + ac[0] * w,
        a[1] + ab[1] * v + ac[1] * w,
        a[2] + ab[2] * v + ac[2] * w,
    ]
}

fn sphere_triangle_hit(
    center: [f32; 3],
    radius: f32,
    [a, b, c]: [[f32; 3]; 3],
) -> Option<([f32; 3], f32, f32)> {
    let raw_n = cross3(sub3(b, a), sub3(c, a));
    let len_sq = dot3(raw_n, raw_n);
    if len_sq <= 1e-12 {
        return None;
    }
    let inv_len = len_sq.sqrt().recip();
    let normal = [raw_n[0] * inv_len, raw_n[1] * inv_len, raw_n[2] * inv_len];
    let signed_dist = dot3(sub3(center, a), normal);
    if signed_dist.abs() > radius {
        return None;
    }
    let closest = closest_point_on_triangle(center, [a, b, c]);
    let delta = sub3(center, closest);
    let distance_sq = dot3(delta, delta);
    (distance_sq <= radius * radius).then_some((normal, signed_dist, distance_sq))
}

fn direction_octant(dir: [f32; 3]) -> i32 {
    let deg = dir[2].clamp(-1.0, 1.0).acos().to_degrees() as i32;
    let angle = if dir[0] < 0.0 { 360 - deg } else { deg };
    (angle % 360) / 45
}

fn octant_cardinal(dir: [f32; 3]) -> [f32; 3] {
    match direction_octant(dir) {
        0 | 7 => [0.0, 0.0, 1.0],
        1 | 2 => [1.0, 0.0, 0.0],
        3 | 4 => [0.0, 0.0, -1.0],
        _ => [-1.0, 0.0, 0.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::pal5::ctr::GrassTri;

    fn leaf() -> GrassLeaf {
        GrassLeaf {
            patch_x: -1,
            patch_z: -1,
            g: [0; 4],
            density: vec![],
            tile_x: 0,
            tile_z: 0,
            tiles_per_edge: 32,
            vertices: vec![],
            triangles: vec![],
        }
    }

    fn face(leaf: &mut GrassLeaf, y: f32, flags: u32, back_face: bool) {
        let a = leaf.vertices.len() as u16;
        leaf.vertices
            .extend([[0., y, 0.], [0., y, 20.], [20., y, 0.]]);
        leaf.triangles.push(GrassTri {
            indices: if back_face {
                [a, a + 2, a + 1]
            } else {
                [a, a + 1, a + 2]
            },
            color: flags,
        });
    }

    fn collision(leaf: GrassLeaf, origin: [f32; 2], patches: &[MpPatch]) -> GroundCollision {
        let ctr = CtrFile {
            version: 8,
            depth: 5,
            leaves: vec![leaf],
        };
        GroundCollision {
            blocks: vec![GroundBlock::new(origin, ctr, patches).unwrap()],
        }
    }

    #[test]
    fn vertical_query_selects_the_highest_eligible_front_face_on_the_segment() {
        let mut leaf = leaf();
        face(&mut leaf, 10., 4, false);
        face(&mut leaf, 25., 0x0003_0002, false);
        face(&mut leaf, 30., 0x0100_0002, false);
        face(&mut leaf, 35., 0x8000_0002, false);
        face(&mut leaf, 40., 0x10, false);
        face(&mut leaf, 45., 2, true);
        face(&mut leaf, -65536., 2, false);
        let ground = collision(leaf, [0., 0.], &[]);
        assert_eq!(ground.height_at(2., 2., 50.), Some(30.));
        assert_eq!(ground.height_at(2., 2., 29.), Some(25.));
        assert_eq!(ground.height_at(2., 2., 20.), Some(10.));
        assert_eq!(ground.height_at(2., 2., 9.), None);
        assert_eq!(ground.height_at(20., 20., 50.), None);
    }

    #[test]
    fn camera_ray_selects_nearest_camera_face_without_affecting_ground_queries() {
        let mut leaf = leaf();
        face(&mut leaf, 10., 2, false);
        face(&mut leaf, 20., 0x10, false);
        face(&mut leaf, 25., 4, false);
        face(&mut leaf, 30., 0x0100_0002, false);
        face(&mut leaf, 35., 0x8000_0010, false);
        face(&mut leaf, 40., 0x10, true);
        let ground = collision(leaf, [0., 0.], &[]);
        let hit = ground
            .camera_ray_distance([2., 50., 2.], [2., 0., 2.])
            .unwrap();
        assert!((hit - 30.).abs() < 1e-5);
        assert_eq!(ground.height_at(2., 2., 23.), Some(10.));
    }

    #[test]
    fn camera_sphere_uses_edge_distance_and_excludes_dynamic_and_movement_only_faces() {
        let mut leaf = leaf();
        face(&mut leaf, 20., 0x10, false);
        face(&mut leaf, 22., 4, false);
        face(&mut leaf, 22., 0x0100_0002, false);
        let ground = collision(leaf, [0., 0.], &[]);
        let center = [12., 22., 12.];
        assert!(ground.camera_sphere_hit(center, 3.).is_none());
        let (normal, distance) = ground.camera_sphere_hit(center, 4.).unwrap();
        assert_eq!(normal, [0., 1., 0.]);
        assert!((distance - 12_f32.sqrt()).abs() < 1e-5);
    }

    #[test]
    fn camera_clearance_pulls_the_eye_in_front_of_the_blocking_face() {
        let mut leaf = leaf();
        face(&mut leaf, 20., 0x10, false);
        let ground = collision(leaf, [0., 0.], &[]);
        let look = [2., 50., 2.];
        let (eye, contact) =
            ground.clear_camera_eye(look, [2., 0., 2.], 4., std::convert::identity);
        assert!((eye[1] - 26.).abs() <= 0.1);
        assert!(contact);
        let recovering = ground.clear_camera_eye(look, [2., 0., 2.], 4., |limit| limit.min(15.));
        assert_eq!(recovering, ([2., 35., 2.], false));
        let clear_eye = [40., 10., 40.];
        assert_eq!(
            ground.clear_camera_eye([40., 50., 40.], clear_eye, 4., std::convert::identity),
            (clear_eye, false)
        );
    }

    #[test]
    fn camera_clearance_reports_grazing_contact_even_without_retraction() {
        let mut leaf = leaf();
        face(&mut leaf, 20., 0x10, false);
        let ground = collision(leaf, [0., 0.], &[]);
        let eye = [2., 25.95, 2.];
        let (cleared, contact) =
            ground.clear_camera_eye([2., 50., 2.], eye, 4., std::convert::identity);
        assert_eq!(cleared, eye);
        assert!(contact);
    }

    #[test]
    fn camera_parallel_to_a_face_reprobes_outward_after_midpoint_retraction() {
        let mut leaf = leaf();
        face(&mut leaf, 20., 0x10, false);
        let ground = collision(leaf, [0., 0.], &[]);
        let look = [40., 24., 10.];
        let eye = [10., 24., 10.];
        assert_eq!(ground.camera_ray_distance(look, eye), None);
        let (cleared, contact) = ground.clear_camera_eye(look, eye, 4., std::convert::identity);
        assert!(contact);
        let edge_clearance = 10. + 40_f32.sqrt();
        assert!(
            (edge_clearance..=edge_clearance + 0.2).contains(&cleared[0]),
            "{cleared:?}"
        );
        assert!(ground.camera_sphere_hit(cleared, 6.).is_none());
    }

    #[test]
    fn scripted_placement_uses_highest_authored_ground_below_ray_top_or_zero() {
        let mut leaf = leaf();
        face(&mut leaf, 60., 2, false);
        face(&mut leaf, 10., 2, false);
        face(&mut leaf, 10_001., 2, false);
        let ground = collision(leaf, [0., 0.], &[]);
        assert_eq!(ground.scripted_placement_height(2., 2.), 60.);
        assert_eq!(ground.scripted_placement_height(20., 20.), 0.);
    }

    #[test]
    fn scripted_arrival_queries_use_their_own_ground_ray_and_existing_admission() {
        let mut leaf = leaf();
        face(&mut leaf, 60., 2, false);
        face(&mut leaf, 10_001., 2, false);
        face(&mut leaf, 100_001., 2, false);
        let ground = collision(leaf, [0., 0.], &[]);
        let clear = movement_grid(1, vec![0]);
        let admitted = movement_grid(1, vec![32]);

        assert_eq!(
            ground.scripted_arrival_query_height(2., 2., 100_000., Some(&admitted)),
            10_001.
        );
        assert_eq!(
            ground.scripted_arrival_query_height(2., 2., 10_000., Some(&admitted)),
            60.
        );
        assert_eq!(
            ground.scripted_arrival_query_height(2., 2., 10_000., Some(&clear)),
            0.
        );
        assert_eq!(
            ground.scripted_arrival_query_height(2., 2., 100_000., None),
            10_001.
        );
        assert_eq!(
            ground.scripted_arrival_query_height(200., 200., 10_000., None),
            0.
        );
    }

    #[test]
    fn admitted_height_probe_distinguishes_zero_height_from_rejection_and_ray_miss() {
        let mut leaf = leaf();
        face(&mut leaf, 0., 2, false);
        face(&mut leaf, 101., 2, false);
        let ground = collision(leaf, [0., 0.], &[]);
        let blocked = movement_grid(1, vec![0]);
        let admitted = movement_grid(1, vec![32]);
        assert_eq!(
            ground.height_at_with_server_map(2., 2., 100., Some(&admitted)),
            Some(0.)
        );
        assert_eq!(
            ground.height_at_with_server_map(2., 2., 100., Some(&blocked)),
            None
        );
        assert_eq!(
            ground.height_at_with_server_map(2., 2., -1., Some(&admitted)),
            None
        );
    }

    #[test]
    fn scripted_walk_arrival_rechecks_ground_from_the_actor_height() {
        use crate::GameType::{PAL5, PAL5Q};

        let mut leaf = leaf();
        face(&mut leaf, 60., 2, false);
        face(&mut leaf, 10., 2, false);
        let ground = collision(leaf, [0., 0.], &[]);
        assert_eq!(ground.scripted_walk_arrival_height(2., 2., 8., PAL5), 10.);
        assert_eq!(ground.scripted_walk_arrival_height(2., 2., 8., PAL5Q), 8.);
        assert_eq!(
            ground.scripted_walk_arrival_height(2., 2., 50.1, PAL5Q),
            60.
        );
        assert_eq!(
            ground.scripted_walk_arrival_height(2., 2., 49.9, PAL5Q),
            49.9
        );
        assert_eq!(ground.scripted_walk_arrival_height(20., 20., 8., PAL5), 8.);
        assert_eq!(ground.scripted_walk_arrival_height(20., 20., 8., PAL5Q), 8.);
    }

    #[test]
    fn grid_uses_the_authored_patch_subrange_and_triangle_diagonal() {
        let mut leaf = leaf();
        leaf.patch_x = 0;
        leaf.patch_z = 0;
        leaf.tile_x = 1;
        leaf.g = [8, 0, 8, 0];
        leaf.density = vec![0];
        leaf.triangles.push(GrassTri {
            indices: [9, 26, 10],
            color: 1,
        });
        let x = BLOCK_WORLD_SIZE;
        let mut heights = vec![0.; PATCH_EDGE * PATCH_EDGE];
        heights[PATCH_EDGE + 9] = 100.;
        let patch = MpPatch {
            min_x: x,
            min_z: 0.,
            grass_anchor: [0.; 3],
            heights,
            normals: vec![],
            colors: vec![],
            tex_table: [0; 4],
            grass_texture_id: None,
            grass: vec![],
        };
        let ground = collision(leaf, [x, 0.], &[patch]);
        assert_eq!(ground.height_at(x + 170., 10., 100.), Some(0.));
        assert_eq!(ground.height_at(x + 175., 15., 100.), Some(50.));
        assert_eq!(ground.height_at(x + 185., 5., 100.), Some(25.));
        assert_eq!(ground.height_at(x + 150., 10., 100.), None);
        assert_eq!(ground.height_at(x + 195., 15., 100.), None);
    }

    fn add_quad(leaf: &mut GrassLeaf, v: [[f32; 3]; 4], flags: u32) {
        let base = leaf.vertices.len() as u16;
        leaf.vertices.extend(v);
        leaf.triangles.push(GrassTri {
            indices: [base, base + 1, base + 2],
            color: flags,
        });
        leaf.triangles.push(GrassTri {
            indices: [base, base + 2, base + 3],
            color: flags,
        });
    }

    fn floor_leaf(min_x: f32, max_x: f32, min_z: f32, max_z: f32, y: f32) -> GrassLeaf {
        let mut leaf = leaf();
        // Front-facing upward floor: (v1 - v0) x (v2 - v0) has +Y.
        add_quad(
            &mut leaf,
            [
                [min_x, y, min_z],
                [min_x, y, max_z],
                [max_x, y, max_z],
                [max_x, y, min_z],
            ],
            2,
        );
        leaf
    }

    fn movement_grid(width: u32, cells: Vec<u8>) -> ServerMapFile {
        use fileformats::pal5::server_map::ServerMapGrid;
        ServerMapFile {
            codec_version: 2,
            width,
            height: cells.len() as u32 / width,
            scale: 10.0,
            field_0c: 2,
            grid: ServerMapGrid::CellFlags(cells),
        }
    }

    #[test]
    fn directional_sweep_and_destination_gate_are_independent() {
        let mut leaf = floor_leaf(0., 100., 0., 100., 0.);
        add_quad(
            &mut leaf,
            [
                [15., 0., 0.],
                [15., 0., 50.],
                [15., 30., 50.],
                [15., 30., 0.],
            ],
            4,
        );
        let ground = collision(leaf, [0., 0.], &[]);
        let clear_map = movement_grid(3, vec![0, 0, WALKABLE_CELL]);
        let blocked_map = movement_grid(3, vec![WALKABLE_CELL, WALKABLE_CELL, 1]);
        let current = [5., 0., 5.];
        let destination = [25., 5.];
        assert!(matches!(
            ground.check_directional_step(
                current,
                destination,
                Some(&clear_map),
                Default::default()
            ),
            StepCheck::WallBlocked(_)
        ));
        assert!(matches!(
            ground.check_directional_step(
                [35., 0., 5.],
                destination,
                Some(&blocked_map),
                Default::default()
            ),
            StepCheck::EdgeBlocked(_)
        ));
        for bypass in [
            MovementBypass {
                actor: true,
                global: false,
            },
            MovementBypass {
                actor: false,
                global: true,
            },
        ] {
            assert!(matches!(
                ground.check_directional_step(current, destination, Some(&blocked_map), bypass),
                StepCheck::Clear(0.)
            ));
        }
        let close = [12., 5.];
        assert!(matches!(
            ground.check_directional_step(
                current,
                close,
                None,
                MovementBypass {
                    actor: true,
                    global: false
                }
            ),
            StepCheck::WallBlocked(_)
        ));
        assert!(matches!(
            ground.check_directional_step(
                current,
                close,
                None,
                MovementBypass {
                    actor: false,
                    global: true
                }
            ),
            StepCheck::Clear(0.)
        ));
        assert!(!server_map_allows_step(Some(&clear_map), [-0.5, 5.]));
        assert!(server_map_allows_step(Some(&clear_map), [-10., 5.]));
        assert!(server_map_allows_step(Some(&clear_map), [30., 5.]));
        assert!(server_map_allows_step(Some(&clear_map), [5., 10.]));
        assert!(server_map_allows_step(None, [5., 5.]));
    }

    #[test]
    fn server_map_admission_uses_the_retail_divisor_not_terrain_block_size() {
        let mut cells = vec![0; 48];
        cells[2 * 8 + 5] = WALKABLE_CELL;
        let mut grid = movement_grid(8, cells);
        grid.field_0c = 4;
        assert!(server_map_allows_step(Some(&grid), [25., 10.]));
        assert!(!server_map_allows_step(Some(&grid), [24.9, 10.]));
        assert!(server_map_allows_step(Some(&grid), [40., 10.]));
    }

    #[test]
    fn neighbor_mask_includes_diagonals_and_second_cardinal_cells_only_in_the_interior() {
        let mut cells = vec![WALKABLE_CELL; 49];
        cells[5 * 7 + 3] = 0;
        cells[4 * 7 + 4] = 0;
        let grid = movement_grid(7, cells);
        assert_eq!(blocked_neighbor_mask(Some(&grid), [35., 35.]), 0x180);
        assert_eq!(blocked_neighbor_mask(Some(&grid), [35., 55.]), 0);
    }

    #[test]
    fn actor_contact_uses_oriented_extents_and_allows_retreat() {
        let basis = [[1., 0., 0.], [0., 0., 1.]];
        let player = ActorFootprint::new([0., 0., 0.], basis, [10., 10.]).unwrap();
        let aligned = ActorFootprint::new([23., 0., 0.], basis, [3., 20.]).unwrap();
        let turned =
            ActorFootprint::new([23., 0., 0.], [[0., 0., -3.], [2., 0., 0.]], [3., 20.]).unwrap();
        assert_eq!(aligned.contact_normal(player, [9.99, 0., 0.]), None);
        assert_eq!(
            aligned.contact_normal(player, [10., 0., 0.]),
            Some([-1., 0., 0.])
        );
        assert_eq!(
            turned.contact_normal(player, [4., 0., 0.]),
            Some([-1., 0., 0.])
        );
        assert_eq!(turned.contact_normal(player, [-1., 0., 0.]), None);
        assert!(turned.contact_normal(player, [4., -40., 0.]).is_some());
        assert!(turned.contact_normal(player, [4., -40.01, 0.]).is_none());
        assert!(turned.contact_normal(player, [4., 45., 0.]).is_some());
    }

    #[test]
    fn actor_contact_is_checked_during_direct_and_scripted_recovery() {
        let ground = collision(floor_leaf(0., 70., 0., 70., 0.), [0., 0.], &[]);
        let current = [20., 0., 20.];
        let delta = [4., 0.];
        let basis = [[1., 0., 0.], [0., 0., 1.]];
        let contacts = ActorContacts {
            player: ActorFootprint::new(current, basis, [10., 10.]),
            npcs: &[ActorFootprint::new([42., 0., 20.], basis, [10., 10.]).unwrap()],
        };
        let mut movement = DirectionalMovement::default();
        let step = |state: &mut DirectionalMovement, dt, bypass| {
            ground.resolve_directional_step(current, delta, dt, state, None, bypass, contacts)
        };
        let recovered = step(&mut movement, 0.01, Default::default()).unwrap();
        assert_eq!(recovered[..2], current[..2]);
        assert!((recovered[2] - current[2]).abs() > 0.0);
        assert!(step(&mut movement, 0.21, Default::default()).is_none());
        assert_eq!(
            ground.resolve_scripted_player_step(current, delta, &mut false, None, contacts),
            Some(recovered)
        );
        assert_eq!(
            step(
                &mut movement,
                0.01,
                MovementBypass {
                    actor: true,
                    global: false
                }
            ),
            Some([24., 0., 20.])
        );
    }

    #[test]
    fn directional_retry_uses_the_current_cells_neighbors_for_both_miss_paths() {
        let mut cells = vec![WALKABLE_CELL; 49];
        cells[5 * 7 + 3] = 0; // +Z is closed by the cell two rows away.
        let open_destination = movement_grid(7, cells.clone());
        cells[4 * 7 + 3] = 0;
        let closed_destination = movement_grid(7, cells);

        for (ground, map) in [
            (floor_leaf(0., 70., 0., 40., 0.), &open_destination),
            (floor_leaf(0., 70., 0., 70., 0.), &closed_destination),
        ] {
            let ground = collision(ground, [0., 0.], &[]);
            let next = ground.resolve_directional_step(
                [35., 0., 35.],
                [0., 7.],
                0.01,
                &mut DirectionalMovement::default(),
                Some(map),
                Default::default(),
                Default::default(),
            );
            assert_eq!(next, Some([36.4, 0., 35.]));
        }
    }

    #[test]
    fn directional_retry_stops_when_the_octant_has_no_clear_choice() {
        let mut cells = vec![0; 49];
        cells[3 * 7 + 3] = WALKABLE_CELL;
        let grid = movement_grid(7, cells);
        let ground = collision(floor_leaf(0., 70., 0., 70., 0.), [0., 0.], &[]);
        assert!(
            ground
                .resolve_directional_step(
                    [35., 0., 35.],
                    [0., 7.],
                    0.01,
                    &mut DirectionalMovement::default(),
                    Some(&grid),
                    Default::default(),
                    Default::default(),
                )
                .is_none()
        );
    }

    #[test]
    fn directional_step_retries_only_while_armed_and_never_retries_a_drop() {
        let ground = collision(floor_leaf(0., 30., 0., 100., 0.), [0., 0.], &[]);
        let current = [29., 0., 20.];
        let mut movement = DirectionalMovement::default();
        let step = |movement: &mut DirectionalMovement, dt| {
            ground.resolve_directional_step(
                current,
                [2., 4.],
                dt,
                movement,
                None,
                Default::default(),
                Default::default(),
            )
        };
        let recovered = step(&mut movement, 0.1).unwrap();
        assert_eq!(recovered[0], current[0]);
        assert!(recovered[2] > current[2]);
        assert!(step(&mut movement, 0.2).is_some());
        assert!(step(&mut movement, 0.001).is_none());
        let mut side_preference = false;
        let recovered = ground
            .resolve_scripted_player_step(
                current,
                [2., 4.],
                &mut side_preference,
                None,
                Default::default(),
            )
            .expect("scripted movement can still recover at the same ledge");
        assert_eq!(recovered[0], current[0]);
        assert!(recovered[2] > current[2]);
        movement.stop();
        assert!(step(&mut movement, 0.01).is_some());

        assert!(
            ground
                .resolve_directional_step(
                    [10., 50., 20.],
                    [1., 0.],
                    0.01,
                    &mut movement,
                    None,
                    Default::default(),
                    Default::default(),
                )
                .is_none()
        );
        assert_eq!(
            ground.resolve_directional_step(
                [10., 49., 20.],
                [1., 0.],
                0.01,
                &mut movement,
                None,
                Default::default(),
                Default::default(),
            ),
            Some([11., 0., 20.])
        );
    }

    #[test]
    fn directional_post_check_rejects_motion_into_a_steep_floor() {
        let mut leaf = floor_leaf(0., 30., 0., 30., 0.);
        add_quad(
            &mut leaf,
            [
                [10., 0., 0.],
                [10., 0., 30.],
                [30., 40., 30.],
                [30., 40., 0.],
            ],
            2,
        );
        face(&mut leaf, 31., 2, false);
        let ground = collision(leaf, [0., 0.], &[]);
        let mut movement = DirectionalMovement::default();
        let current = [9., 0., 5.];
        let delta = [3., 0.];
        assert!(matches!(
            ground.check_directional_step(current, [12., 5.], None, Default::default()),
            StepCheck::Clear(4.)
        ));
        assert!(
            ground
                .resolve_directional_step(
                    current,
                    delta,
                    0.01,
                    &mut movement,
                    None,
                    Default::default(),
                    Default::default(),
                )
                .is_none()
        );
        assert_eq!(
            ground.resolve_directional_step(
                current,
                delta,
                0.01,
                &mut movement,
                None,
                MovementBypass {
                    actor: false,
                    global: true
                },
                Default::default(),
            ),
            Some([12., 4., 5.])
        );
    }

    #[test]
    fn directional_post_check_does_not_replace_the_accepted_floor_height() {
        let mut leaf = floor_leaf(0., 30., 0., 30., 18.);
        face(&mut leaf, 25., 2, false);
        let ground = collision(leaf, [0., 0.], &[]);
        let current = [5., 0., 5.];
        assert_eq!(ground.height_at(8., 5., 20.), Some(18.));
        assert_eq!(ground.height_at(8., 5., 28.), Some(25.));
        assert_eq!(
            ground.resolve_directional_step(
                current,
                [3., 0.],
                0.01,
                &mut DirectionalMovement::default(),
                None,
                Default::default(),
                Default::default(),
            ),
            Some([8., 18., 5.])
        );
    }

    #[test]
    fn directional_wall_retry_stays_on_the_near_side_and_scales_the_slide() {
        let mut leaf = floor_leaf(0., 100., 0., 100., 0.);
        add_quad(
            &mut leaf,
            [
                [25., 0., 0.],
                [25., 0., 100.],
                [25., 40., 100.],
                [25., 40., 0.],
            ],
            2,
        );
        let ground = collision(leaf, [0., 0.], &[]);
        for (delta, expected_z) in [([10., 0.], 22.), ([10., -4.], 16.4)] {
            let pos = ground
                .resolve_directional_step(
                    [20., 0., 20.],
                    delta,
                    0.01,
                    &mut DirectionalMovement::default(),
                    None,
                    Default::default(),
                    Default::default(),
                )
                .expect("wall retry should slide along the wall");
            assert_eq!(pos[..2], [20., 0.]);
            assert!((pos[2] - expected_z).abs() < 1e-5, "{pos:?}");
        }
    }

    #[test]
    fn resolve_npc_step_blocks_drop_of_50_without_retrying() {
        let mut leaf = floor_leaf(0., 30., 0., 30., 100.);
        add_quad(
            &mut leaf,
            [
                [30., 50., 0.],
                [30., 50., 30.],
                [60., 50., 30.],
                [60., 50., 0.],
            ],
            2,
        );
        let ground = collision(leaf, [0., 0.], &[]);
        let mut side_pref = false;
        // Direct step lands on y=50 (drop == 50 >= MAX_STEP_DROP), so retail skips all retries.
        let res = ground.resolve_npc_step([29., 100., 15.], [50., 15.], 5., &mut side_pref);
        assert_eq!(res, None);
    }

    #[test]
    fn resolve_npc_step_slides_along_blocking_wall_and_ignores_backface() {
        let mut leaf = floor_leaf(0., 100., 0., 100., 0.);
        // Wall at x = 25 with normal (-1, 0, 0), blocking +X movement.
        add_quad(
            &mut leaf,
            [
                [25., 0., 0.],
                [25., 0., 100.],
                [25., 40., 100.],
                [25., 40., 0.],
            ],
            2,
        );
        let ground = collision(leaf, [0., 0.], &[]);
        let mut side_pref = false;
        // Moving diagonally (+X, +Z) hits wall at x=25 (sphere radius 5 at x=21) and slides along +Z.
        let res = ground
            .resolve_npc_step([18., 0., 20.], [48., 50.], 4., &mut side_pref)
            .expect("should slide along wall");
        assert!(
            (res[0] - 18.).abs() < 1e-3,
            "expected slide along Z, got {res:?}"
        );
        assert!(res[2] > 20., "expected +Z progress, got {res:?}");

        // Moving away (-X) from the same wall ignores it because dot(move_dir, normal) > -0.01.
        let away = ground
            .resolve_npc_step([21., 0., 20.], [5., 20.], 4., &mut side_pref)
            .expect("moving away from wall should be clear");
        assert!((away[0] - 17.).abs() < 1e-3);
    }

    #[test]
    fn resolve_npc_step_recovers_on_ground_miss_via_octant_cardinal() {
        // Floor covers x in [0, 30], z in [0, 100].
        let ground = collision(floor_leaf(0., 30., 0., 100., 0.), [0., 0.], &[]);
        let mut side_pref = false;
        // At x=29, moving (+1, +2) crosses x=30 (ground miss); octant 0 picks (0, 0, +1).
        let res = ground
            .resolve_npc_step([29., 0., 20.], [39., 40.], 4., &mut side_pref)
            .expect("should recover along +Z cardinal");
        assert!((res[0] - 29.).abs() < 1e-3);
        assert!(res[2] > 20.);
    }

    #[test]
    fn resolve_npc_step_uses_retry3_and_flips_side_pref() {
        // Floor covers x in [0, 40], z in [0, 20].
        // Actor is at (39, 0, 19.5) walking +X (blocked by ground miss at x=40).
        // Retry 1 tries +X (still misses).
        // Retry 2 with side_pref=false tries (0,1,0) x (-1,0,0) = +Z (misses z > 20).
        // Retry 3 tries -Z (clear!) and flips side_pref to true.
        let ground = collision(floor_leaf(0., 40., 0., 20., 0.), [0., 0.], &[]);
        let mut side_pref = false;
        let res = ground
            .resolve_npc_step([39., 0., 19.5], [60., 19.5], 5., &mut side_pref)
            .expect("retry 3 should step into -Z");
        assert!((res[0] - 39.).abs() < 1e-3);
        assert!((res[2] - 18.5).abs() < 1e-3);
        assert!(side_pref, "successful retry 3 must toggle side_pref");
    }
}
