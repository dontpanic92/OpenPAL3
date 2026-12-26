use std::collections::HashMap;

use anyhow::{Context, ensure};
use fileformats::rwbs::clump::Clump;
use radiance::math::{Mat44, Vec3};

const EDGE_LIMIT: usize = 100;
const INSET: f32 = 0.9;
const EDGE_MARGIN: f32 = 0.001;

#[derive(Clone, Copy, PartialEq)]
struct Xz(f32, f32);

impl Xz {
    fn add(self, b: Self) -> Self {
        Self(self.0 + b.0, self.1 + b.1)
    }

    fn sub(self, b: Self) -> Self {
        Self(self.0 - b.0, self.1 - b.1)
    }

    fn scale(self, s: f32) -> Self {
        Self(self.0 * s, self.1 * s)
    }

    fn dot(self, b: Self) -> f64 {
        f64::from(self.0) * f64::from(b.0) + f64::from(self.1) * f64::from(b.1)
    }

    fn cross(self, b: Self) -> f64 {
        f64::from(self.0) * f64::from(b.1) - f64::from(self.1) * f64::from(b.0)
    }
}

fn xz(v: Vec3) -> Xz {
    Xz(v.x, v.z)
}

fn wide_length(v: Vec3) -> f64 {
    let [x, y, z] = [v.x, v.y, v.z].map(f64::from);
    (x * x + y * y + z * z).sqrt()
}

#[derive(Clone, Copy)]
struct Edge {
    a: Xz,
    segment: Xz,
    tangent: Xz,
    inward: Xz,
}

struct Polygon {
    edges: [Edge; 3],
    neighbors: [Option<usize>; 3],
    center: Vec3,
    midpoints: [Vec3; 3],
    costs: [f32; 3],
    normal: Vec3,
    offset: f32,
}

enum Segment {
    Inside,
    Cross(usize, Xz),
    Outside,
}

impl Polygon {
    fn new(vertices: [Vec3; 3]) -> anyhow::Result<Self> {
        let [a, b, c] = vertices;
        let cross = Vec3::cross(&Vec3::sub(&a, &b), &Vec3::sub(&a, &c));
        // Retail inserts reversed faces too; keep their directed edges and graph order.
        ensure!(cross.y != 0., "vertical or degenerate NPC floor triangle");
        let inv = 1. / wide_length(cross);
        let normal = Vec3::new(
            (f64::from(cross.x) * inv) as f32,
            (f64::from(cross.y) * inv) as f32,
            (f64::from(cross.z) * inv) as f32,
        );
        let center_axis = |a: f32, b: f32, c: f32| {
            ((f64::from(b) + f64::from(c) + f64::from(a)) * f64::from(1_f32 / 3.)) as f32
        };
        let midpoints = std::array::from_fn(|i| {
            let a = vertices[i];
            let b = vertices[(i + 1) % 3];
            Vec3::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5, (a.z + b.z) * 0.5)
        });
        Ok(Self {
            edges: std::array::from_fn(|i| {
                let a = xz(vertices[i]);
                let segment = xz(vertices[(i + 1) % 3]).sub(a);
                let inv = 1. / segment.dot(segment).sqrt();
                let tangent = Xz(
                    (f64::from(segment.0) * inv) as f32,
                    (f64::from(segment.1) * inv) as f32,
                );
                Edge {
                    a,
                    segment,
                    tangent,
                    inward: Xz(tangent.1, -tangent.0),
                }
            }),
            neighbors: [None; 3],
            center: Vec3::new(
                center_axis(a.x, b.x, c.x),
                center_axis(a.y, b.y, c.y),
                center_axis(a.z, b.z, c.z),
            ),
            midpoints,
            costs: std::array::from_fn(|i| {
                wide_length(Vec3::sub(&midpoints[i], &midpoints[(i + 1) % 3])) as f32
            }),
            normal,
            offset: -((xz(normal).dot(xz(a)) + f64::from(normal.y) * f64::from(a.y)) as f32),
        })
    }

    fn contains(&self, p: Xz) -> bool {
        self.edges
            .iter()
            .all(|edge| p.sub(edge.a).dot(edge.inward) >= 0.)
    }

    fn segment(&self, start: Xz, end: Xz) -> Segment {
        if start == end {
            return Segment::Outside;
        }
        let step = end.sub(start);
        let mut inside = 0;
        for (i, edge) in self.edges.iter().enumerate() {
            if end.sub(edge.a).dot(edge.inward) > 0. {
                inside += 1;
            } else if start.sub(edge.a).dot(edge.inward) >= 0. {
                let determinant = step.cross(edge.segment);
                if determinant == 0. {
                    continue;
                }
                let inv = f64::from((1. / determinant) as f32);
                let relative = edge.a.sub(start);
                let along_edge = (relative.cross(step) * inv) as f32;
                if (0. ..=1.).contains(&along_edge) {
                    let t = (relative.cross(edge.segment) * inv) as f32;
                    return Segment::Cross(
                        i,
                        Xz(t.mul_add(step.0, start.0), t.mul_add(step.1, start.1)),
                    );
                }
            }
        }
        if inside == 3 {
            Segment::Inside
        } else {
            Segment::Outside
        }
    }

    fn clamp(&self, p: Xz) -> Xz {
        let center = xz(self.center);
        match self.segment(center, p) {
            Segment::Cross(_, hit) => center.add(hit.sub(center).scale(INSET)),
            Segment::Inside => p,
            Segment::Outside => center,
        }
    }

    fn ground(&self, p: Xz) -> Vec3 {
        let y = -(xz(self.normal).dot(p) + f64::from(self.offset)) / f64::from(self.normal.y);
        Vec3::new(p.0, y as f32, p.1)
    }

    fn project(&self, p: Vec3) -> Vec3 {
        let p = xz(p);
        self.ground(if self.contains(p) { p } else { self.clamp(p) })
    }

    fn slide(&self, i: usize, hit: Xz, end: Xz) -> (Xz, Xz) {
        let edge = self.edges[i];
        let mut slide = hit.add(edge.tangent.scale(end.sub(hit).dot(edge.tangent) as f32));
        let d = slide.sub(edge.a).dot(edge.inward);
        if d <= f64::from(EDGE_MARGIN) {
            let bias = if d <= 0. {
                (f64::from(EDGE_MARGIN) - d) as f32
            } else {
                EDGE_MARGIN
            };
            slide = slide.add(edge.inward.scale(bias));
        }
        let start = self.clamp(hit);
        (start, start.add(slide.sub(start).scale(INSET)))
    }
}

pub(super) struct NpcFloor(Vec<Polygon>);

#[derive(Clone, Copy)]
struct Node {
    polygon: usize,
    position: Vec3,
}

enum Step {
    Moved(Node),
    Stopped,
    Limit,
}

impl NpcFloor {
    pub(super) fn from_clumps(clumps: &[Clump]) -> anyhow::Result<Self> {
        let mut triangles = Vec::new();
        for clump in clumps {
            // RenderWare inserts streamed atomics at the head of the clump list.
            for atomic in clump.atomics.iter().rev() {
                let geometry = clump
                    .geometries
                    .get(atomic.geometry as usize)
                    .context("invalid NPC floor geometry")?;
                let vertices = geometry
                    .morph_targets
                    .first()
                    .and_then(|target| target.vertices.as_ref())
                    .context("missing NPC floor vertices")?;
                let mut matrix = Mat44::new_identity();
                let mut frame_index = atomic.frame as usize;
                for _ in 0..clump.frames.len() {
                    let frame = clump
                        .frames
                        .get(frame_index)
                        .context("invalid NPC floor frame")?;
                    matrix =
                        Mat44::multiplied(&crate::loaders::dff::frame_transform(frame), &matrix);
                    if frame.parent == -1 {
                        break;
                    }
                    frame_index =
                        usize::try_from(frame.parent).context("invalid NPC floor parent")?;
                }
                ensure!(
                    clump
                        .frames
                        .get(frame_index)
                        .is_some_and(|frame| frame.parent == -1),
                    "cyclic or missing NPC floor frame"
                );
                let points: Vec<_> = vertices
                    .iter()
                    .map(|v| Vec3::crossed_mat(&Vec3::new(v.x, v.y, v.z), &matrix))
                    .collect();
                for triangle in &geometry.triangles {
                    let [Some(a), Some(b), Some(c)] =
                        triangle.index.map(|i| points.get(usize::from(i)))
                    else {
                        anyhow::bail!("invalid NPC floor vertex index");
                    };
                    triangles.push([*a, *b, *c]);
                }
            }
        }
        Self::from_triangles(triangles)
    }

    pub(super) fn from_triangles(triangles: Vec<[Vec3; 3]>) -> anyhow::Result<Self> {
        type VertexKey = [u32; 3];
        type EdgeKey = [VertexKey; 2];
        let vertex_key = |v: Vec3| [v.x, v.y, v.z].map(|x| if x == 0. { 0 } else { x.to_bits() });
        let mut polys = Vec::new();
        let mut sides = Vec::new();
        let mut owners: HashMap<EdgeKey, Vec<(usize, usize)>> = HashMap::new();
        for triangle in triangles {
            ensure!(
                triangle
                    .iter()
                    .all(|v| [v.x, v.y, v.z].iter().all(|x| x.is_finite())),
                "non-finite NPC floor vertex"
            );
            let [a, b, c] = triangle.map(vertex_key);
            if a == b || b == c || c == a {
                continue;
            }
            let keys = [[a, b], [b, c], [c, a]].map(|mut pair| {
                pair.sort_unstable();
                pair
            });
            let polygon = polys.len();
            polys.push(Polygon::new(triangle)?);
            for (edge, key) in keys.into_iter().enumerate() {
                owners.entry(key).or_default().push((polygon, edge));
            }
            sides.push(keys);
        }
        ensure!(!polys.is_empty(), "empty NPC floor");
        for (polygon, keys) in sides.into_iter().enumerate() {
            let mut candidates: Vec<_> = keys
                .iter()
                .enumerate()
                .flat_map(|(edge, key)| {
                    owners[key]
                        .iter()
                        .map(move |&(other, side)| (other, edge, side))
                })
                .filter(|&(other, _, _)| other != polygon)
                .collect();
            candidates.sort_unstable();
            let mut linked_candidate = None;
            for (other, edge, side) in candidates {
                if linked_candidate != Some(other) && polys[polygon].neighbors[edge].is_none() {
                    polys[polygon].neighbors[edge] = Some(other);
                    polys[other].neighbors[side] = Some(polygon);
                    linked_candidate = Some(other);
                }
            }
        }
        Ok(Self(polys))
    }

    fn endpoint(&self, input: Vec3) -> Option<Node> {
        if ![input.x, input.y, input.z].iter().all(|v| v.is_finite()) {
            return None;
        }
        let p = xz(input);
        let mut best = None;
        let mut score = f32::INFINITY;
        for (i, poly) in self.0.iter().enumerate() {
            if poly.contains(p) {
                let error = (poly.ground(p).y - input.y).abs();
                if error < score {
                    score = error;
                    best = Some(i);
                }
            }
        }
        if best.is_none() {
            for (i, poly) in self.0.iter().enumerate() {
                if let Segment::Cross(_, hit) = poly.segment(xz(poly.center), p) {
                    let distance = wide_length(Vec3::sub(&poly.ground(hit), &input)) as f32;
                    if distance < score {
                        score = distance;
                        best = Some(i);
                    }
                }
            }
        }
        best.map(|polygon| Node {
            polygon,
            position: self.0[polygon].project(input),
        })
    }

    fn chord(&self, start: Node, goal: Vec3) -> bool {
        let mut polygon = start.polygon;
        for _ in 0..self.0.len() {
            let poly = &self.0[polygon];
            match poly.segment(xz(start.position), xz(goal)) {
                Segment::Inside => return true,
                Segment::Outside => return false,
                Segment::Cross(edge, _) => match poly.neighbors[edge] {
                    Some(next) => polygon = next,
                    None => return false,
                },
            }
        }
        false
    }

    fn step(&self, start: Node, goal: Vec3, edge_limit: usize) -> Step {
        let (mut a, mut b) = (xz(start.position), xz(goal));
        let mut polygon = start.polygon;
        let mut crossings = 0;
        loop {
            let poly = &self.0[polygon];
            match poly.segment(a, b) {
                Segment::Inside => {
                    return Step::Moved(Node {
                        polygon,
                        position: poly.ground(b),
                    });
                }
                Segment::Outside => return Step::Stopped,
                Segment::Cross(edge, hit) => {
                    crossings += 1;
                    if crossings >= edge_limit {
                        return Step::Limit;
                    }
                    if let Some(next) = poly.neighbors[edge] {
                        (polygon, a) = (next, hit);
                    } else {
                        (a, b) = poly.slide(edge, hit, b);
                    }
                }
            }
        }
    }

    pub(super) fn can_project(&self, goal: Vec3) -> bool {
        self.endpoint(goal).is_some()
    }

    pub(super) fn route(&self, start: Vec3, goal: Vec3, radius: f32) -> Option<NpcRoute> {
        let start = self.endpoint(start)?;
        let goal = self.endpoint(goal)?;
        let mut search = vec![SearchNode::default(); self.0.len()];
        search[goal.polygon].cost = 0.;
        let mut frontier = Frontier(vec![(0., goal.polygon)]);
        loop {
            let (_, i) = frontier.pop()?;
            if i == start.polygon {
                break;
            }
            let poly = &self.0[i];
            for (edge, neighbor) in poly.neighbors.iter().enumerate() {
                let Some(j) = *neighbor else { continue };
                let d = search[i].cost + poly.costs[edge.abs_diff(search[i].incoming)];
                if d >= search[j].cost {
                    continue;
                }
                let open_index = if search[j].cost.is_infinite() {
                    frontier.0.len()
                } else if let Some(k) = frontier.0.iter().position(|&(_, id)| id == j) {
                    k
                } else {
                    continue;
                };
                let Some(incoming) = self.0[j].neighbors.iter().position(|&n| n == Some(i)) else {
                    continue;
                };
                search[j] = SearchNode { cost: d, incoming };
                let delta = Vec3::sub(&start.position, &self.0[j].center);
                let priority = d + delta.x.abs().max(delta.y.abs()).max(delta.z.abs());
                frontier.update(open_index, (priority, j));
            }
        }
        let mut nodes = vec![start];
        let mut i = start.polygon;
        while i != goal.polygon {
            let poly = &self.0[i];
            let edge = search[i].incoming;
            nodes.push(Node {
                polygon: i,
                position: poly.project(poly.midpoints[edge]),
            });
            i = poly.neighbors[edge]?;
            if nodes.len() > self.0.len() {
                return None;
            }
        }
        nodes.push(goal);
        Some(NpcRoute {
            current: start,
            nodes,
            cursor: 0,
            radius,
        })
    }
}

#[derive(Clone)]
struct SearchNode {
    cost: f32,
    incoming: usize,
}

impl Default for SearchNode {
    fn default() -> Self {
        Self {
            cost: f32::INFINITY,
            incoming: 0,
        }
    }
}

// Equal priorities rise in neither insertion nor decrease; pop prefers the right child.
struct Frontier(Vec<(f32, usize)>);

impl Frontier {
    fn update(&mut self, mut i: usize, entry: (f32, usize)) {
        if i == self.0.len() {
            self.0.push(entry);
        }
        while i > 0 {
            let parent = (i - 1) / 2;
            if self.0[parent].0 <= entry.0 {
                break;
            }
            self.0[i] = self.0[parent];
            i = parent;
        }
        self.0[i] = entry;
    }

    fn pop(&mut self) -> Option<(f32, usize)> {
        let result = *self.0.first()?;
        let tail = self.0.pop()?;
        if !self.0.is_empty() {
            let mut i = 0;
            while 2 * i + 1 < self.0.len() {
                let mut child = 2 * i + 1;
                if child + 1 < self.0.len() && self.0[child + 1].0 <= self.0[child].0 {
                    child += 1;
                }
                self.0[i] = self.0[child];
                i = child;
            }
            self.update(i, tail);
        }
        Some(result)
    }
}

pub(super) struct NpcRoute {
    current: Node,
    nodes: Vec<Node>,
    cursor: usize,
    radius: f32,
}

pub(super) enum RouteUpdate {
    Active,
    Moved { position: Vec3, heading: Vec3 },
    Finished,
}

impl NpcRoute {
    fn delta(&self, distance: f32) -> Vec3 {
        let mut delta = Vec3::sub(&self.nodes[self.cursor].position, &self.current.position);
        let length = wide_length(delta);
        if length > f64::from(distance) {
            let round_and_scale = |v| (f64::from(v) / length) as f32 * distance;
            delta = Vec3::new(
                round_and_scale(delta.x),
                round_and_scale(delta.y),
                round_and_scale(delta.z),
            );
        }
        let zero_small = |v: f32| if v.abs() < 0.005 { 0. } else { v };
        Vec3::new(
            zero_small(delta.x),
            zero_small(delta.y),
            zero_small(delta.z),
        )
    }

    pub(super) fn update(
        &mut self,
        floor: &NpcFloor,
        distance: f32,
        mut bsp_clear: impl FnMut(Vec3, Vec3) -> bool,
    ) -> RouteUpdate {
        if !distance.is_finite() || distance <= 0. {
            return RouteUpdate::Active;
        }
        let mut delta = self.delta(distance);
        if delta.x == 0. && delta.z == 0. {
            let reached = self.nodes[self.cursor];
            self.current.position = reached.position;
            self.cursor += 1;
            if self.cursor == self.nodes.len() {
                return RouteUpdate::Finished;
            }
            while self.cursor + 1 < self.nodes.len()
                && floor.chord(reached, self.nodes[self.cursor + 1].position)
            {
                self.cursor += 1;
            }
            return RouteUpdate::Active;
        }

        if self.cursor + 1 < self.nodes.len() {
            let source = self.current.position;
            let Xz(x, z) = floor.0[self.current.polygon].clamp(xz(source));
            let ray_start = Vec3::new(x, source.y + self.radius, z);
            let old_cursor = self.cursor;
            for i in old_cursor + 1..self.nodes.len() {
                let p = self.nodes[i].position;
                if !bsp_clear(ray_start, Vec3::new(p.x, p.y + self.radius, p.z)) {
                    break;
                }
                if floor.chord(self.current, p) {
                    self.cursor = i;
                }
            }
            if self.cursor != old_cursor {
                delta = self.delta(distance);
            }
        }
        match floor.step(
            self.current,
            Vec3::add(&self.current.position, &delta),
            EDGE_LIMIT,
        ) {
            Step::Moved(node) => {
                self.current = node;
                RouteUpdate::Moved {
                    position: node.position,
                    heading: delta,
                }
            }
            Step::Limit => {
                log::warn!("PAL4 NPC floor step exceeded {EDGE_LIMIT} crossings");
                RouteUpdate::Finished
            }
            Step::Stopped => RouteUpdate::Finished,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal4::camera_collision::CameraCollision;
    use common::store_ext::StoreExt2;
    use fileformats::rwbs::{read_bsp, read_dff};

    fn stock_floor() -> (NpcFloor, mini_fs::MiniFs) {
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let bytes = vfs
            .read_to_end("/gamedata/scenedata/Q09/Q09Y/Q09Y_floor.dff")
            .unwrap();
        (
            NpcFloor::from_clumps(&read_dff(&bytes).unwrap()).unwrap(),
            vfs,
        )
    }

    fn v(x: f32, y: f32, z: f32) -> Vec3 {
        Vec3::new(x, y, z)
    }

    fn assert_position(actual: Vec3, expected: Vec3, tolerance: f32) {
        assert!(
            Vec3::sub(&actual, &expected).norm() <= tolerance,
            "{actual:?} != {expected:?}"
        );
    }

    #[test]
    #[ignore = "requires original PAL4 M01/1 floor and BSP; set PAL4_ASSET_ROOT"]
    fn original_m01_monster_navigation_rejects_bsp_shortcut() {
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let floor_bytes =
            std::fs::read(root.join("gamedata/scenedata/scenedata/m01/1/1_floor.dff")).unwrap();
        let floor = NpcFloor::from_clumps(&read_dff(&floor_bytes).unwrap()).unwrap();
        assert_eq!(floor.0.len(), 1339);
        let bsp_bytes = std::fs::read(root.join("gamedata/m01/m01/1/1.bsp")).unwrap();
        let mut bsp = CameraCollision::default();
        for world in read_bsp(&bsp_bytes).unwrap() {
            bsp.add_bsp(&world.sector).unwrap();
        }
        assert!(bsp.has_npc_bsp());
        let start = v(46.404804, -24.15229, -717.20483);
        let goal = v(16.865608, -130.78258, -882.26807);
        for (enforce_bsp, first) in [
            (true, v(46.76696, -24.138983, -714.7367)),
            (false, v(46.835995, -24.138363, -714.7445)),
        ] {
            let mut route = floor.route(start, goal, 25.).unwrap();
            let mut rejected = false;
            let mut position = start;
            for tick in 1..=1439 {
                let result = route.update(&floor, 150. / 60., |a, b| {
                    let clear = !enforce_bsp || bsp.npc_bsp_clear(a, b);
                    rejected |= !clear;
                    clear
                });
                assert_eq!(matches!(result, RouteUpdate::Finished), tick == 1439);
                if let RouteUpdate::Moved {
                    position: moved, ..
                } = result
                {
                    position = moved;
                }
                if tick == 2 {
                    assert_eq!(rejected, enforce_bsp);
                    assert_position(position, first, 0.001);
                }
            }
            assert_position(position, goal, 0.01);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 M06/1 base floor; set PAL4_ASSET_ROOT"]
    fn original_m06_overlay_monster_navigation_uses_base_floor() {
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let bytes =
            std::fs::read(root.join("gamedata/scenedata/scenedata/M06/1/1_floor.dff")).unwrap();
        let floor = NpcFloor::from_clumps(&read_dff(&bytes).unwrap()).unwrap();
        assert_eq!(floor.0.len(), 1333);
        let spawn = v(-591.057, 0.3, 749.4534);
        let mut route = floor
            .route(spawn, v(spawn.x, spawn.y, spawn.z + 80.), 25.)
            .unwrap();
        let mut position = spawn;
        let empty_bsp = CameraCollision::default();
        for tick in 1..=34 {
            let result = route.update(&floor, 150. / 60., |a, b| empty_bsp.npc_bsp_clear(a, b));
            assert_eq!(matches!(result, RouteUpdate::Finished), tick == 34);
            if let RouteUpdate::Moved {
                position: moved, ..
            } = result
            {
                position = moved;
            }
            if tick == 2 {
                assert_position(position, v(spawn.x, 0.6, 751.9534), 0.001);
            }
        }
        assert_position(position, v(spawn.x, 0.6, 829.4534), 0.001);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_q09y_npc_navigation_routes() {
        let (floor, vfs) = stock_floor();
        let bytes = vfs
            .read_to_end("/gamedata/PALWorld/Q09/Q09Y/Q09Y.bsp")
            .unwrap();
        let mut bsp = CameraCollision::default();
        for world in read_bsp(&bytes).unwrap() {
            bsp.add_bsp(&world.sector).unwrap();
        }
        assert!(bsp.has_npc_bsp());
        let start = v(-2325.632, 376.11307, -1858.5635);
        let goal = v(-2209.4856, 375.5439, -1801.9387);
        assert_eq!(floor.endpoint(start).unwrap().polygon, 650);
        assert_eq!(floor.endpoint(goal).unwrap().polygon, 833);
        let radius = 32.78986;
        let mut route = floor.route(start, goal, radius).unwrap();
        assert_eq!(route.nodes.len(), 17);
        let mut final_position = start;
        let mut accepted_rays = 0;
        let mut rays = 0;
        for tick in 1..=176 {
            let update = route.update(&floor, 45. * (1. / 60.), |a, b| {
                let clear = bsp.npc_bsp_clear(a, b);
                rays += 1;
                accepted_rays += usize::from(clear);
                clear
            });
            match update {
                RouteUpdate::Active => {
                    assert_eq!(tick, 1);
                    assert_eq!(route.cursor, 14);
                }
                RouteUpdate::Moved { position, .. } => {
                    assert_eq!(
                        route.cursor,
                        if tick <= 19 { 14 } else { 16 },
                        "tick {tick}"
                    );
                    if tick == 2 {
                        assert_eq!(route.current.polygon, 650);
                        assert_position(position, v(-2325.0801, 376.42792, -1858.0557), 0.0005);
                    }
                    final_position = position;
                }
                RouteUpdate::Finished => assert_eq!(tick, 176),
            }
            assert_eq!(matches!(update, RouteUpdate::Finished), tick == 176);
        }
        assert_eq!((rays, accepted_rays), (20, 2));
        assert_eq!(route.current.polygon, 833);
        assert_position(final_position, v(-2209.4856, 375.54388, -1801.9387), 0.0005);

        let first = v(-49.6717, 275.8441, -1424.1523);
        let second = v(-27.8758, 274.4037, -1446.644);
        let raw_end = v(251.2683, 274.5948, -1344.2021);
        let grounded_end = v(raw_end.x, 275.1428, raw_end.z);
        for (start, goal, grounded, radius, nodes, finish) in [
            (
                v(78.89578, 266.75204, -1363.6653),
                first,
                first,
                radius,
                5,
                193,
            ),
            (
                v(107.77226, 266.4627, -1387.5239),
                second,
                second,
                25.79943,
                7,
                200,
            ),
            (first, raw_end, grounded_end, radius, 9, 419),
            (second, raw_end, grounded_end, 25.79943, 9, 400),
        ] {
            let mut authored = floor.route(start, goal, radius).unwrap();
            assert_eq!(authored.nodes.len(), nodes);
            for tick in 1..=finish {
                let update = authored.update(&floor, 45. * (1. / 60.), |_, _| {
                    panic!("authored walk selects its final point before the BSP pass")
                });
                assert_eq!(matches!(update, RouteUpdate::Finished), tick == finish);
                if tick == finish - 1 {
                    let RouteUpdate::Moved { position, .. } = update else {
                        panic!("missing final position")
                    };
                    assert_position(position, grounded, 0.0005);
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_q09y_npc_navigation_finite_edges_and_wall_slides() {
        let (floor, _) = stock_floor();
        assert_eq!(floor.0.len(), 2936);
        assert_eq!(
            floor.0.iter().flat_map(|p| p.neighbors).flatten().count(),
            7282
        );
        let source = Node {
            polygon: 0,
            position: v(-3743.0522, 221.69824, -2462.878),
        };
        let target = v(-3740.3567, 0., -2457.961);
        assert!(matches!(floor.step(source, target, 1), Step::Limit));
        assert!(matches!(
            floor.step(source, source.position, EDGE_LIMIT),
            Step::Stopped
        ));
        let Step::Moved(open) = floor.step(source, target, EDGE_LIMIT) else {
            panic!("blocked open edge")
        };
        assert_eq!(open.polygon, 2);
        assert_position(open.position, v(-3740.3567, 221.4704, -2457.961), 0.0005);

        let Step::Moved(finite) = floor.step(
            Node {
                polygon: 0,
                position: floor.0[0].center,
            },
            v(-3652.6753, 0., -2519.018),
            EDGE_LIMIT,
        ) else {
            panic!("finite edge walk failed")
        };
        assert_eq!(finite.polygon, 11);
        assert_eq!(xz(finite.position).0, -3652.6753);

        for (face, start, target, end_face, expected) in [
            (
                0,
                v(-3765.191, 223.63655, -2466.429),
                v(-3776.5474, 0., -2450.3113),
                0,
                Xz(-3772.484, -2450.5088),
            ),
            (
                14,
                v(-3656.3848, 0., -1163.9745),
                v(-3747.6553, 0., -1175.5829),
                17,
                Xz(-3716.0818, -1159.9036),
            ),
            (
                196,
                v(-3158.6453, 0., -1272.8975),
                v(-3070.1118, 0., -1231.5437),
                196,
                Xz(-3127.1738, -1252.7572),
            ),
            (
                2856,
                v(2395.8215, 0., -175.85736),
                v(2206.405, 0., -52.462982),
                2753,
                Xz(2218.7488, -108.4484),
            ),
        ] {
            let Step::Moved(result) = floor.step(
                Node {
                    polygon: face,
                    position: start,
                },
                target,
                EDGE_LIMIT,
            ) else {
                panic!("wall slide failed from {face}")
            };
            assert_eq!(result.polygon, end_face);
            assert_position(
                result.position,
                v(expected.0, result.position.y, expected.1),
                0.00025,
            );
        }
    }

    #[test]
    fn endpoint_uses_live_xyz_and_retains_first_face_on_ties() {
        let face = |y| [v(0., y, 0.), v(0., y, 8.), v(8., y, 0.)];
        let floor = NpcFloor::from_triangles(vec![face(1.), face(9.)]).unwrap();
        assert_eq!(floor.endpoint(v(1., 5., 1.)).unwrap().polygon, 0);
        assert_eq!(floor.endpoint(v(1., 8., 1.)).unwrap().polygon, 1);
        assert_eq!(floor.endpoint(v(8., 8., 0.)).unwrap().polygon, 1);
        let outside = floor.endpoint(v(9., 8., 1.)).unwrap();
        assert_eq!(outside.polygon, 1);
        assert!(floor.0[1].contains(xz(outside.position)));
        assert!(floor.route(v(1., 8., 1.), v(1., 1., 1.), 1.).is_none());
    }

    #[test]
    fn shared_edge_links_retain_native_reciprocal_overwrite_order() {
        let floor = NpcFloor::from_triangles(
            (0..4)
                .map(|y| [v(0., 0., 0.), v(0., 0., 8.), v(8., y as f32, 0.)])
                .collect(),
        )
        .unwrap();
        let edge_owners: Vec<_> = floor.0.iter().map(|polygon| polygon.neighbors[0]).collect();
        assert_eq!(edge_owners, [Some(3), Some(0), Some(0), Some(0)]);
    }
}
