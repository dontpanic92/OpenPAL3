use std::io::{Cursor, Read};

use anyhow::{Context, bail};
use byteorder::{LittleEndian, ReadBytesExt};
use miniz_oxide::{
    DataFormat, MZFlush, MZStatus,
    inflate::stream::{InflateState, inflate},
};

const MSK_MAGIC: &[u8; 6] = b"MASK1\0";

/// Minimum `|normal.y|` for a triangle to be treated as walkable ground rather
/// than a vertical wall/obstacle (~63 degree max slope).
const FLOOR_MIN_NORMAL_Y: f32 = 0.45;

/// Default step-up / step-down tolerances and character body height used by
/// [`MskFile::resolve_move`].
const DEFAULT_MAX_STEP_UP: f32 = 6.0;
const DEFAULT_MAX_STEP_DOWN: f32 = 10.0;
const DEFAULT_BODY_HEIGHT: f32 = 10.0;

/// Parsed SWD5/SWDHC `.msk` walkmesh and collision octree (`MASK1`).
///
/// Format:
/// - `b"MASK1\0"` (6 bytes)
/// - `compressed_size: u32` (little-endian)
/// - zlib-compressed payload (typically terminated with `Z_SYNC_FLUSH`
///   `00 00 ff ff` rather than `Z_FINISH`)
///
/// Decompressed payload:
/// - `flags: u32`, `epsilon: f32`, `node_count: u32`
/// - Recursive octree starting at root:
///   - `bbox_min: [f32; 3]`, `bbox_max: [f32; 3]`, `scale: [f32; 3]`
///   - `is_leaf: u32` (`0` = 8 child nodes, `1` = quantized triangle mesh)
///   - Leaf: `vert_count: u32`, `vert_count * [u16; 3]` (`pos = bbox_min + q * scale`),
///     `index_count: u32`, `index_count * u16` (triangle list).
#[derive(Debug, Clone)]
pub struct MskFile {
    pub flags: u32,
    pub epsilon: f32,
    pub node_count: u32,
    pub root: MskNode,
}

#[derive(Debug, Clone)]
pub struct MskNode {
    pub bbox_min: [f32; 3],
    pub bbox_max: [f32; 3],
    pub kind: MskNodeKind,
}

#[derive(Debug, Clone)]
pub enum MskNodeKind {
    Branch(Box<[MskNode; 8]>),
    Leaf {
        floor_tris: Vec<[[f32; 3]; 3]>,
        wall_tris: Vec<[[f32; 3]; 3]>,
    },
}

impl MskFile {
    /// Build a collision leaf from already world-space DFF mask triangles.
    pub fn from_triangles(triangles: impl IntoIterator<Item = [[f32; 3]; 3]>) -> Option<Self> {
        let mut bbox_min = [f32::INFINITY; 3];
        let mut bbox_max = [f32::NEG_INFINITY; 3];
        let mut floor_tris = Vec::new();
        let mut wall_tris = Vec::new();
        for tri in triangles {
            let Some(is_floor) = is_floor_triangle(tri) else {
                continue;
            };
            for vertex in tri {
                for axis in 0..3 {
                    bbox_min[axis] = bbox_min[axis].min(vertex[axis]);
                    bbox_max[axis] = bbox_max[axis].max(vertex[axis]);
                }
            }
            if is_floor {
                floor_tris.push(tri);
            } else {
                wall_tris.push(tri);
            }
        }
        if floor_tris.is_empty() && wall_tris.is_empty() {
            return None;
        }
        Some(Self {
            flags: 0,
            epsilon: 0.0,
            node_count: 1,
            root: MskNode {
                bbox_min,
                bbox_max,
                kind: MskNodeKind::Leaf {
                    floor_tris,
                    wall_tris,
                },
            },
        })
    }

    pub fn read(data: &[u8]) -> anyhow::Result<Self> {
        if data.len() < 10 || &data[0..6] != MSK_MAGIC {
            bail!("invalid .msk header (expected MASK1)");
        }
        let compressed_size = u32::from_le_bytes([data[6], data[7], data[8], data[9]]) as usize;
        let stream = data
            .get(10..10 + compressed_size)
            .unwrap_or_else(|| &data[10..]);
        let raw = decompress_zlib_sync(stream).context("decompressing .msk MASK1 payload")?;

        let mut cursor = Cursor::new(raw.as_slice());
        let flags = cursor.read_u32::<LittleEndian>()?;
        let epsilon = cursor.read_f32::<LittleEndian>()?;
        let node_count = cursor.read_u32::<LittleEndian>()?;
        let root = read_node(&mut cursor)?;

        Ok(Self {
            flags,
            epsilon,
            node_count,
            root,
        })
    }

    /// Sample the walkable ground height at `(x, z)`.
    ///
    /// When `ref_y` is `Some(ry)`, returns the walkable floor height closest to
    /// `ry` within `[ry - max_step_down, ry + max_step_up]`. When `ref_y` is
    /// `None`, returns the highest walkable floor at `(x, z)`.
    pub fn sample_ground_y(
        &self,
        x: f32,
        z: f32,
        ref_y: Option<f32>,
        max_step_up: f32,
        max_step_down: f32,
    ) -> Option<f32> {
        let mut best: Option<f32> = None;
        self.root
            .sample_ground_y(x, z, ref_y, max_step_up, max_step_down, &mut best);
        best
    }

    /// Returns `true` if the horizontal segment `p0 -> p1` (within the vertical
    /// body band `[min_y + 0.5, max_y + body_height]`) intersects a wall
    /// triangle in the walkmesh.
    pub fn segment_hits_wall(&self, p0: [f32; 3], p1: [f32; 3], body_height: f32) -> bool {
        let seg_min = [
            p0[0].min(p1[0]) - 1e-3,
            p0[1].min(p1[1]) + 0.5,
            p0[2].min(p1[2]) - 1e-3,
        ];
        let seg_max = [
            p0[0].max(p1[0]) + 1e-3,
            p0[1].max(p1[1]) + body_height,
            p0[2].max(p1[2]) + 1e-3,
        ];
        self.root.segment_hits_wall(p0, p1, seg_min, seg_max)
    }

    /// Test a sphere against the decoded triangles, including horizontal faces.
    pub fn overlaps_sphere(&self, center: [f32; 3], radius: f32) -> bool {
        self.root.overlaps_sphere(
            center,
            radius * radius,
            center.map(|v| v - radius),
            center.map(|v| v + radius),
        )
    }

    /// Resolve a player movement step from `from` by `delta_xz`.
    ///
    /// Attempts the full move first; if blocked by walkmesh bounds or a wall
    /// triangle, attempts wall-sliding along axis-aligned and diagonal
    /// projections. If `from` itself is off the walkmesh (e.g., after a
    /// scripted teleport), allows movement freely until back on-mesh.
    pub fn resolve_move(&self, from: [f32; 3], delta_xz: [f32; 2]) -> Option<[f32; 3]> {
        let dx = delta_xz[0];
        let dz = delta_xz[1];
        if dx == 0.0 && dz == 0.0 {
            return Some(from);
        }

        let try_step = |tx: f32, tz: f32| -> Option<[f32; 3]> {
            let new_y = self.sample_ground_y(
                tx,
                tz,
                Some(from[1]),
                DEFAULT_MAX_STEP_UP,
                DEFAULT_MAX_STEP_DOWN,
            )?;
            let to = [tx, new_y, tz];
            if self.segment_hits_wall(from, to, DEFAULT_BODY_HEIGHT) {
                return None;
            }
            Some(to)
        };

        // 1. Full step.
        if let Some(pos) = try_step(from[0] + dx, from[2] + dz) {
            return Some(pos);
        }

        // Safety valve: if the starting position is not on the walkmesh at all,
        // do not trap the player.
        let on_mesh = self
            .sample_ground_y(
                from[0],
                from[2],
                Some(from[1]),
                DEFAULT_MAX_STEP_UP,
                DEFAULT_MAX_STEP_DOWN,
            )
            .is_some();
        if !on_mesh {
            let tx = from[0] + dx;
            let tz = from[2] + dz;
            let y = self
                .sample_ground_y(tx, tz, None, DEFAULT_MAX_STEP_UP, DEFAULT_MAX_STEP_DOWN)
                .unwrap_or(from[1]);
            return Some([tx, y, tz]);
        }

        Self::try_projected_slide(delta_xz, |cx, cz| try_step(from[0] + cx, from[2] + cz))
    }

    /// Approximate slide used when the full step is blocked.
    pub fn try_projected_slide(
        [dx, dz]: [f32; 2],
        mut try_step: impl FnMut(f32, f32) -> Option<[f32; 3]>,
    ) -> Option<[f32; 3]> {
        // X-only, Z-only, and ±45° projections.
        // Pick the valid candidate with the largest positive dot product along
        // the intended movement direction.
        let diag = std::f32::consts::FRAC_1_SQRT_2;
        let len = (dx * dx + dz * dz).sqrt();
        let candidates = [
            (dx, 0.0),
            (0.0, dz),
            (
                (dx * diag - dz * diag) * diag,
                (dx * diag + dz * diag) * diag,
            ),
            (
                (dx * diag + dz * diag) * diag,
                (-dx * diag + dz * diag) * diag,
            ),
        ];

        let mut best: Option<([f32; 3], f32)> = None;
        for (cx, cz) in candidates {
            if cx.abs() < 1e-5 && cz.abs() < 1e-5 {
                continue;
            }
            let progress = (cx * dx + cz * dz) / len;
            if progress <= 1e-4 {
                continue;
            }
            if let Some(pos) = try_step(cx, cz) {
                if best.map_or(true, |(_, p)| progress > p) {
                    best = Some((pos, progress));
                }
            }
        }

        best.map(|(pos, _)| pos)
    }

    /// Snap a spawned/teleported position onto the walkmesh floor if available.
    pub fn snap_spawn_y(&self, pos: [f32; 3]) -> f32 {
        // First look near the authored Y so multi-level spawns stay on their floor.
        if let Some(y) = self.sample_ground_y(pos[0], pos[2], Some(pos[1]), 2.5, 2.5) {
            return y;
        }
        // If authored Y is 0 (common script default) and the terrain lives at a
        // different elevation, snap to the walkmesh floor.
        if pos[1].abs() < 1e-3 {
            if let Some(y) = self.sample_ground_y(pos[0], pos[2], None, 0.0, 0.0) {
                return y;
            }
        }
        pos[1]
    }
}

impl MskNode {
    fn contains_xz(&self, x: f32, z: f32) -> bool {
        const EPS: f32 = 1e-3;
        x >= self.bbox_min[0] - EPS
            && x <= self.bbox_max[0] + EPS
            && z >= self.bbox_min[2] - EPS
            && z <= self.bbox_max[2] + EPS
    }

    fn overlaps_aabb(&self, min: [f32; 3], max: [f32; 3]) -> bool {
        self.bbox_min[0] <= max[0]
            && self.bbox_max[0] >= min[0]
            && self.bbox_min[1] <= max[1]
            && self.bbox_max[1] >= min[1]
            && self.bbox_min[2] <= max[2]
            && self.bbox_max[2] >= min[2]
    }

    fn overlaps_sphere(
        &self,
        center: [f32; 3],
        radius_sq: f32,
        min: [f32; 3],
        max: [f32; 3],
    ) -> bool {
        if !self.overlaps_aabb(min, max) {
            return false;
        }
        match &self.kind {
            MskNodeKind::Branch(children) => children
                .iter()
                .any(|child| child.overlaps_sphere(center, radius_sq, min, max)),
            MskNodeKind::Leaf {
                floor_tris,
                wall_tris,
            } => floor_tris
                .iter()
                .chain(wall_tris)
                .any(|tri| sphere_overlaps_triangle(center, radius_sq, *tri)),
        }
    }

    fn sample_ground_y(
        &self,
        x: f32,
        z: f32,
        ref_y: Option<f32>,
        max_step_up: f32,
        max_step_down: f32,
        best: &mut Option<f32>,
    ) {
        if !self.contains_xz(x, z) {
            return;
        }
        if let Some(ry) = ref_y {
            if self.bbox_max[1] < ry - max_step_down - 1e-3
                || self.bbox_min[1] > ry + max_step_up + 1e-3
            {
                return;
            }
        }

        match &self.kind {
            MskNodeKind::Branch(children) => {
                for child in children.iter() {
                    child.sample_ground_y(x, z, ref_y, max_step_up, max_step_down, best);
                }
            }
            MskNodeKind::Leaf { floor_tris, .. } => {
                for tri in floor_tris {
                    let Some(y) = interpolate_tri_y(x, z, tri) else {
                        continue;
                    };
                    match ref_y {
                        Some(ry) => {
                            if y >= ry - max_step_down && y <= ry + max_step_up {
                                let better =
                                    best.map_or(true, |cur| (y - ry).abs() < (cur - ry).abs());
                                if better {
                                    *best = Some(y);
                                }
                            }
                        }
                        None => {
                            if best.map_or(true, |cur| y > cur) {
                                *best = Some(y);
                            }
                        }
                    }
                }
            }
        }
    }

    fn segment_hits_wall(
        &self,
        p0: [f32; 3],
        p1: [f32; 3],
        seg_min: [f32; 3],
        seg_max: [f32; 3],
    ) -> bool {
        if !self.overlaps_aabb(seg_min, seg_max) {
            return false;
        }
        match &self.kind {
            MskNodeKind::Branch(children) => children
                .iter()
                .any(|c| c.segment_hits_wall(p0, p1, seg_min, seg_max)),
            MskNodeKind::Leaf { wall_tris, .. } => {
                let y_lo = seg_min[1];
                let y_hi = seg_max[1];
                for tri in wall_tris {
                    let tri_min_y = tri[0][1].min(tri[1][1]).min(tri[2][1]);
                    let tri_max_y = tri[0][1].max(tri[1][1]).max(tri[2][1]);
                    if tri_max_y < y_lo || tri_min_y > y_hi {
                        continue;
                    }
                    // Project the vertical wall triangle onto its longest XZ edge
                    // and test 2D segment intersection with p0 -> p1.
                    if segment_intersects_wall_tri_xz(p0, p1, tri) {
                        return true;
                    }
                }
                false
            }
        }
    }
}

fn decompress_zlib_sync(input: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut state = InflateState::new_boxed(DataFormat::Zlib);
    let mut out = Vec::with_capacity(input.len().saturating_mul(2).max(256));
    let mut in_pos = 0usize;
    let mut buf = [0u8; 4096];

    loop {
        let res = inflate(&mut state, &input[in_pos..], &mut buf, MZFlush::Sync);
        in_pos += res.bytes_consumed;
        if res.bytes_written > 0 {
            out.extend_from_slice(&buf[..res.bytes_written]);
        }
        match res.status {
            Ok(MZStatus::StreamEnd) => break,
            Ok(MZStatus::Ok) => {
                if in_pos >= input.len() && res.bytes_written == 0 {
                    break;
                }
            }
            Ok(MZStatus::NeedDict) => bail!("unexpected zlib preset dictionary in .msk"),
            Err(err) => {
                if in_pos >= input.len() && !out.is_empty() {
                    break;
                }
                bail!("zlib inflate error: {err:?}");
            }
        }
    }
    Ok(out)
}

fn read_vec3<R: Read>(r: &mut R) -> std::io::Result<[f32; 3]> {
    let x = r.read_f32::<LittleEndian>()?;
    let y = r.read_f32::<LittleEndian>()?;
    let z = r.read_f32::<LittleEndian>()?;
    Ok([x, y, z])
}

fn read_node<R: Read>(r: &mut R) -> anyhow::Result<MskNode> {
    let bbox_min = read_vec3(r)?;
    let bbox_max = read_vec3(r)?;
    let scale = read_vec3(r)?;
    let is_leaf = r.read_u32::<LittleEndian>()?;

    let kind = match is_leaf {
        1 => {
            let vert_count = r.read_u32::<LittleEndian>()? as usize;
            let mut verts = Vec::with_capacity(vert_count);
            for _ in 0..vert_count {
                let qx = r.read_u16::<LittleEndian>()? as f32;
                let qy = r.read_u16::<LittleEndian>()? as f32;
                let qz = r.read_u16::<LittleEndian>()? as f32;
                verts.push([
                    bbox_min[0] + qx * scale[0],
                    bbox_min[1] + qy * scale[1],
                    bbox_min[2] + qz * scale[2],
                ]);
            }

            let index_count = r.read_u32::<LittleEndian>()? as usize;
            let mut indices = Vec::with_capacity(index_count);
            for _ in 0..index_count {
                indices.push(r.read_u16::<LittleEndian>()? as usize);
            }

            let mut floor_tris = Vec::new();
            let mut wall_tris = Vec::new();
            for chunk in indices.chunks_exact(3) {
                let (Some(&a), Some(&b), Some(&c)) = (
                    verts.get(chunk[0]),
                    verts.get(chunk[1]),
                    verts.get(chunk[2]),
                ) else {
                    continue;
                };
                match is_floor_triangle([a, b, c]) {
                    Some(true) => floor_tris.push([a, b, c]),
                    Some(false) => wall_tris.push([a, b, c]),
                    None => (),
                }
            }

            MskNodeKind::Leaf {
                floor_tris,
                wall_tris,
            }
        }
        0 => {
            let mut children = Vec::with_capacity(8);
            for _ in 0..8 {
                children.push(read_node(r)?);
            }
            let arr: [MskNode; 8] = children
                .try_into()
                .map_err(|_| anyhow::anyhow!("expected 8 octree children"))?;
            MskNodeKind::Branch(Box::new(arr))
        }
        other => bail!("unexpected .msk octree node kind {other}"),
    };

    Ok(MskNode {
        bbox_min,
        bbox_max,
        kind,
    })
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(u: [f32; 3], v: [f32; 3]) -> [f32; 3] {
    [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ]
}

fn sphere_overlaps_triangle(center: [f32; 3], radius_sq: f32, [a, b, c]: [[f32; 3]; 3]) -> bool {
    let normal = cross3(sub3(b, a), sub3(c, a));
    let normal_sq = dot3(normal, normal);
    let plane_dot = dot3(sub3(center, a), normal);
    if plane_dot * plane_dot > radius_sq * normal_sq {
        return false;
    }

    // Edge half-spaces are unaffected by projecting the center onto the plane.
    let edges = [(a, b), (b, c), (c, a)];
    if normal_sq > 0.0
        && edges
            .iter()
            .all(|&(start, end)| dot3(cross3(sub3(end, start), sub3(center, start)), normal) >= 0.0)
    {
        return true;
    }
    edges.into_iter().any(|(start, end)| {
        let edge = sub3(end, start);
        let start_to_center = sub3(center, start);
        let len_sq = dot3(edge, edge);
        let t = if len_sq > 0.0 {
            (dot3(start_to_center, edge) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let offset = sub3(start_to_center, edge.map(|v| v * t));
        dot3(offset, offset) <= radius_sq
    })
}

fn is_floor_triangle([a, b, c]: [[f32; 3]; 3]) -> Option<bool> {
    let normal = cross3(sub3(b, a), sub3(c, a));
    let nlen = dot3(normal, normal).sqrt();
    let ny = normal[1];
    (nlen.is_finite() && nlen >= 1e-6).then(|| (ny / nlen).abs() >= FLOOR_MIN_NORMAL_Y)
}

fn interpolate_tri_y(x: f32, z: f32, tri: &[[f32; 3]; 3]) -> Option<f32> {
    let [a, b, c] = *tri;
    let v0x = b[0] - a[0];
    let v0z = b[2] - a[2];
    let v1x = c[0] - a[0];
    let v1z = c[2] - a[2];
    let denom = v0x * v1z - v1x * v0z;
    if denom.abs() < 1e-6 {
        return None;
    }
    let px = x - a[0];
    let pz = z - a[2];
    let u = (px * v1z - v1x * pz) / denom;
    let v = (v0x * pz - px * v0z) / denom;
    let w = 1.0 - u - v;
    const EPS: f32 = -1e-4;
    if u >= EPS && v >= EPS && w >= EPS {
        Some(w * a[1] + u * b[1] + v * c[1])
    } else {
        None
    }
}

fn segment_intersects_wall_tri_xz(p0: [f32; 3], p1: [f32; 3], tri: &[[f32; 3]; 3]) -> bool {
    let edges = [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])];
    for (ea, eb) in edges {
        let edx = eb[0] - ea[0];
        let edz = eb[2] - ea[2];
        if edx * edx + edz * edz < 1e-6 {
            continue;
        }
        if segments_intersect_2d(
            (p0[0], p0[2]),
            (p1[0], p1[2]),
            (ea[0], ea[2]),
            (eb[0], eb[2]),
        ) {
            return true;
        }
    }
    false
}

fn segments_intersect_2d(a: (f32, f32), b: (f32, f32), c: (f32, f32), d: (f32, f32)) -> bool {
    let r = (b.0 - a.0, b.1 - a.1);
    let s = (d.0 - c.0, d.1 - c.1);
    let rxs = r.0 * s.1 - r.1 * s.0;
    if rxs.abs() < 1e-6 {
        return false;
    }
    let qp = (c.0 - a.0, c.1 - a.1);
    let t = (qp.0 * s.1 - qp.1 * s.0) / rxs;
    let u = (qp.0 * r.1 - qp.1 * r.0) / rxs;
    (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)
}

#[cfg(test)]
mod tests {
    use miniz_oxide::deflate::compress_to_vec_zlib;

    use super::*;

    #[test]
    fn sphere_contact_respects_triangle_edges_and_corners() {
        let mesh = MskFile::from_triangles([[[0., 4., 0.], [4., 4., 0.], [0., 4., 4.]]]).unwrap();
        assert!(mesh.overlaps_sphere([1., 5., 1.], 1.));
        assert!(mesh.overlaps_sphere([2.5, 4., 2.5], 1.));
        assert!(!mesh.overlaps_sphere([3., 4., 3.], 1.));
        assert!(!mesh.overlaps_sphere([4.8, 4., -0.8], 1.));
    }

    #[test]
    fn world_space_mask_blocks_a_wall_and_snaps_movement_to_ground() {
        let a = [10., -4., 20.];
        let b = [30., -4., 20.];
        let c = [30., 0., 40.];
        let d = [10., 0., 40.];
        let wall = [[10., -3., 30.], [20., -3., 30.], [10., 6., 30.]];
        let mesh = MskFile::from_triangles([[a, b, c], [a, c, d], wall]).unwrap();
        let from = [12., -2.2, 29.];
        assert!(mesh.resolve_move(from, [0., 2.]).is_none());
        let other_side = mesh.resolve_move([25., -2.2, 29.], [0., 2.]).unwrap();
        assert_eq!(other_side[2], 31.);
        assert!((other_side[1] + 1.8).abs() < 1e-5);
    }

    fn build_single_leaf_msk(
        bmin: [f32; 3],
        bmax: [f32; 3],
        verts: &[[f32; 3]],
        indices: &[u16],
        sync_flush_truncate: bool,
    ) -> Vec<u8> {
        let scale = [
            (bmax[0] - bmin[0]) / 65500.0,
            (bmax[1] - bmin[1]) / 65500.0,
            (bmax[2] - bmin[2]) / 65500.0,
        ];
        let mut raw = Vec::new();
        raw.extend_from_slice(&512u32.to_le_bytes());
        raw.extend_from_slice(&0.01f32.to_le_bytes());
        raw.extend_from_slice(&1u32.to_le_bytes());
        for v in bmin.iter().chain(bmax.iter()).chain(scale.iter()) {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.extend_from_slice(&1u32.to_le_bytes()); // is_leaf
        raw.extend_from_slice(&(verts.len() as u32).to_le_bytes());
        for v in verts {
            for i in 0..3 {
                let q = if scale[i] > 0.0 {
                    ((v[i] - bmin[i]) / scale[i]).round().clamp(0.0, 65535.0) as u16
                } else {
                    0
                };
                raw.extend_from_slice(&q.to_le_bytes());
            }
        }
        raw.extend_from_slice(&(indices.len() as u32).to_le_bytes());
        for &idx in indices {
            raw.extend_from_slice(&idx.to_le_bytes());
        }

        let mut compressed = compress_to_vec_zlib(&raw, 6);
        if sync_flush_truncate {
            // Strip the 4-byte Adler-32 trailer to emulate Z_SYNC_FLUSH streams.
            compressed.truncate(compressed.len().saturating_sub(4));
        }

        let mut out = Vec::new();
        out.extend_from_slice(MSK_MAGIC);
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        out.extend_from_slice(&compressed);
        out
    }

    #[test]
    fn parses_sloped_floor_and_wall_and_resolves_movement() {
        // 20x20 floor sloping from y=0 at z=0 to y=4 at z=20, plus a vertical
        // wall bisecting z=10 for x in [0, 10].
        let verts = [
            [0.0, 0.0, 0.0],   // 0
            [20.0, 0.0, 0.0],  // 1
            [20.0, 4.0, 20.0], // 2
            [0.0, 4.0, 20.0],  // 3
            [0.0, 0.0, 10.0],  // 4 (wall bottom-left)
            [10.0, 0.0, 10.0], // 5 (wall bottom-right)
            [10.0, 8.0, 10.0], // 6 (wall top-right)
            [0.0, 8.0, 10.0],  // 7 (wall top-left)
        ];
        let indices = [
            0, 1, 2, 0, 2, 3, // sloped floor
            4, 5, 6, 4, 6, 7, // vertical wall
        ];
        let bytes = build_single_leaf_msk(
            [-1.0, -1.0, -1.0],
            [25.0, 10.0, 25.0],
            &verts,
            &indices,
            true,
        );
        let msk = MskFile::read(&bytes).expect("parse msk");

        // Sample ground height halfway up the slope (z = 10 -> y ≈ 2.0).
        let y = msk.sample_ground_y(15.0, 10.0, None, 6.0, 10.0).unwrap();
        assert!((y - 2.0).abs() < 0.05, "expected y ≈ 2.0, got {y}");

        // Off-mesh returns None.
        assert!(msk.sample_ground_y(30.0, 10.0, None, 6.0, 10.0).is_none());

        // Walking diagonally across the wall at z=10 (x=5) slides along X
        // instead of crossing z=10.
        let moved = msk.resolve_move([5.0, 1.8, 9.0], [2.0, 2.0]).unwrap();
        assert!(
            moved[2] < 10.0,
            "should not cross wall at z=10, got {moved:?}"
        );
        assert!(moved[0] > 5.0, "should slide along +X, got {moved:?}");

        // Walking off the x=0 edge slides along Z.
        let slid = msk.resolve_move([0.5, 1.0, 5.0], [-2.0, 2.0]).unwrap();
        assert!(
            slid[0] >= 0.0 && slid[2] > 5.0,
            "expected Z slide, got {slid:?}"
        );
    }

    #[test]
    fn multi_level_floors_pick_nearest_to_ref_y() {
        let verts = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 0.0, 10.0],
            [0.0, 12.0, 0.0],
            [10.0, 12.0, 0.0],
            [10.0, 12.0, 10.0],
        ];
        let indices = [0, 1, 2, 3, 4, 5];
        let bytes = build_single_leaf_msk(
            [-1.0, -1.0, -1.0],
            [12.0, 15.0, 12.0],
            &verts,
            &indices,
            false,
        );
        let msk = MskFile::read(&bytes).expect("parse msk");

        let lower = msk.sample_ground_y(7.0, 3.0, Some(0.5), 6.0, 10.0).unwrap();
        let upper = msk
            .sample_ground_y(7.0, 3.0, Some(11.5), 6.0, 10.0)
            .unwrap();
        assert!(lower.abs() < 0.05, "expected lower floor ~0, got {lower}");
        assert!(
            (upper - 12.0).abs() < 0.05,
            "expected upper floor ~12, got {upper}"
        );
    }
}
