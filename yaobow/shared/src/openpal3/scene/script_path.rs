use anyhow::{Context, Result, bail, ensure};
use radiance::math::Vec3;
use std::collections::HashMap;

use super::{ScriptPathBox, ScriptPathFootprint};
use crate::openpal3::loaders::scn_loader::ScnNode;

type Coord = (i32, i32);

#[derive(Clone, Copy, Debug)]
pub struct ScriptPathCell {
    pub walkable: bool,
    pub clearance: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct ScriptPathObject {
    pub active: bool,
    pub kind: u8,
    pub pass_state: bool,
    pub substate: u32,
}

/// Source-derived requests, not full native model/activity/height/task initialization.
#[derive(Clone, Debug)]
pub struct ScriptPathRegistration {
    pub object: ScriptPathObject,
    pub model_footprint: bool,
    pub trigger_rectangle: Option<[i32; 4]>,
}

impl ScriptPathRegistration {
    pub fn initial_for_node(node: &ScnNode) -> Result<Self> {
        Self::initial_with_flags(node, node.script_flags())
    }

    fn initial_with_flags(node: &ScnNode, runtime_flags: u8) -> Result<Self> {
        let object = ScriptPathObject::initial_for_node(node)?;
        let (model_footprint, handled) = match object.kind {
            _ if node.name == "+3" => (false, true),
            5 | 7 => (true, false),
            1
            | 2
            | 8
            | 11..=13
            | 16..=17
            | 19
            | 22..=23
            | 26
            | 29..=30
            | 33..=34
            | 38
            | 40..=42 => (true, true),
            25 => (object.substate == 0, true),
            28 => (object.substate == 1, true),
            24 | 31 => (false, true),
            _ => (false, false),
        };
        Ok(Self {
            object,
            model_footprint,
            trigger_rectangle: (!handled && runtime_flags & 1 != 0).then_some([
                node.nav_trigger_coord_min.0,
                node.nav_trigger_coord_min.1,
                node.nav_trigger_coord_max.0,
                node.nav_trigger_coord_max.1,
            ]),
        })
    }
}

impl ScriptPathObject {
    pub(super) fn restored_for_node(node: &ScnNode) -> Self {
        Self {
            active: node.active != 0,
            kind: node.node_type as u8,
            pass_state: node.w24 >> 8 != 0,
            substate: node.ladder_nav_coord1.0 as u32,
        }
    }

    /// Initial navigation metadata only; native actions can subsequently change pass-state.
    pub fn initial_for_node(node: &ScnNode) -> Result<Self> {
        let kind = node.node_type as u8;
        let substate = node.ladder_nav_coord1.0 as u32;
        let authored = node.w24 >> 8 != 0;
        let pass_state = if node.name == "+3" {
            authored
        } else {
            match kind {
                1 | 2 | 8 | 12 | 16 | 19 | 23 | 26 | 30 | 41 | 42 => false,
                5 | 7 | 29 | 33 | 34 | 36 | 38 | 40 => true,
                11 => substate == 1,
                17 => substate as u8 != 0,
                22 => node.ladder_nav_coord2.1 as u8 != 0,
                25 if substate == 0 => false,
                28 if substate == 1 => node.switch_state != 0,
                37 => bail!("PAL3 type37 navigation initialization requires its model-state owner"),
                _ => authored,
            }
        };
        Ok(Self {
            active: node.active != 0,
            kind,
            pass_state,
            substate,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ScriptPathRestorePose {
    pub position: Vec3,
    pub yaw: f32,
}

impl ScriptPathRestorePose {
    pub(super) fn ensure_finite(self) -> Result<()> {
        ensure!(
            [self.position.x, self.position.y, self.position.z, self.yaw]
                .iter()
                .all(|v| v.is_finite()),
            "Invalid PAL3 restoration pose"
        );
        Ok(())
    }
}

/// Type33 copies saved position/metadata without republishing its retained grid footprint.
#[derive(Debug)]
pub struct ScriptPathPositionRestoration {
    pub object: ScriptPathObject,
    pub position: Vec3,
}

impl ScriptPathPositionRestoration {
    pub fn new(initial: &ScnNode, restored: &ScnNode) -> Result<Self> {
        ensure!(
            initial.node_type as u8 == 33 && restored.node_type as u8 == 33,
            "Unverified PAL3 position-only restoration kind"
        );
        ensure!(
            [
                restored.position.x,
                restored.position.y,
                restored.position.z
            ]
            .iter()
            .all(|value| value.is_finite()),
            "Invalid PAL3 restored position"
        );
        Ok(Self {
            object: ScriptPathObject::restored_for_node(restored),
            position: restored.position,
        })
    }
}

/// Type5/type7/type34 projection of 42b5b0, not a save reader or live owner.
/// Apply saved metadata, erase, publish, then final_position without rerasterizing.
#[derive(Debug)]
pub struct ScriptPathRestoration {
    pub object: ScriptPathObject,
    pub erase: ScriptPathRestorePose,
    pub publish: ScriptPathRestorePose,
    pub final_position: Vec3,
}

impl ScriptPathRestoration {
    pub fn new(
        initial: &ScnNode,
        restored: &ScnNode,
        current_position: Vec3,
        work_state: u8,
    ) -> Result<Self> {
        let kind = restored.node_type as u8;
        ensure!(
            matches!(kind, 5 | 7 | 34) && initial.node_type as u8 == kind,
            "Unverified PAL3 object restoration kind"
        );
        ensure!(
            initial.nav_layer as u8 == restored.nav_layer as u8,
            "Unverified PAL3 restoration layer change"
        );
        let mut erase = ScriptPathRestorePose {
            position: current_position,
            yaw: restored.rotation,
        };
        let mut publish = erase;
        if kind == 7 {
            erase.yaw = initial.rotation;
        } else {
            publish.position = if kind == 5 && restored.ladder_nav_coord1.0 != 1 && work_state == 3
            {
                ensure!(
                    (1..=16).contains(&restored.d84),
                    "Unverified PAL3 restored path endpoint"
                );
                let end = restored.d84 as usize * 12;
                // Restore accepts count1; path_waypoints excludes single-point routes.
                let point = restored
                    .b88
                    .get(end - 12..end)
                    .context("Missing PAL3 restored path endpoint")?;
                Vec3::new(
                    f32::from_le_bytes(point[0..4].try_into().unwrap()),
                    f32::from_le_bytes(point[4..8].try_into().unwrap()),
                    f32::from_le_bytes(point[8..12].try_into().unwrap()),
                )
            } else {
                restored.position
            };
        }
        let final_position = if restored.dw184.get(5).copied().unwrap_or(0) != 0 {
            restored.position
        } else {
            publish.position
        };
        for pose in [
            erase,
            publish,
            ScriptPathRestorePose {
                position: final_position,
                yaw: restored.rotation,
            },
        ] {
            pose.ensure_finite()?;
        }
        Ok(Self {
            object: ScriptPathObject::restored_for_node(restored),
            erase,
            publish,
            final_position,
        })
    }
}

#[derive(Debug)]
pub struct ScriptPathLayerTransfer {
    pub source_layer: usize,
    pub destination_layer: usize,
    pub erase: ScriptPathRestorePose,
    pub publish: ScriptPathRestorePose,
}

/// Type40 transfers use the old SCN/cache and precede the saved metadata copy.
#[derive(Debug)]
pub struct ScriptPathLayerRestoration {
    pub transfer: Option<ScriptPathLayerTransfer>,
    pub object: ScriptPathObject,
    pub final_position: Vec3,
}

impl ScriptPathLayerRestoration {
    /// Height must use the destination's native cell-height policy, not renderer terrain.
    pub fn new(
        current: &ScnNode,
        restored: &ScnNode,
        pose: ScriptPathRestorePose,
        model_height: f32,
        height: impl FnOnce(usize, (i32, i32)) -> Result<f32>,
    ) -> Result<Self> {
        ensure!(
            current.node_type as u8 == 40 && restored.node_type as u8 == 40,
            "Unverified PAL3 layer restoration kind"
        );
        let source_layer = current.nav_layer as u8 as usize;
        let destination_layer = restored.nav_layer as u8 as usize;
        ensure!(
            source_layer < 2 && destination_layer < 2,
            "Unverified PAL3 restoration layer"
        );
        pose.ensure_finite()?;
        let transfer = if source_layer != destination_layer {
            let coord = if destination_layer == 0 {
                current.ladder_nav_coord1
            } else {
                current.ladder_nav_coord2
            };
            ensure!(
                model_height.is_finite() && model_height >= 0.,
                "Invalid PAL3 restoration model height"
            );
            let mut publish = pose;
            publish.position.y = height(destination_layer, coord)? + model_height;
            publish.ensure_finite()?;
            Some(ScriptPathLayerTransfer {
                source_layer,
                destination_layer,
                erase: pose,
                publish,
            })
        } else {
            None
        };
        let mut final_position = transfer
            .as_ref()
            .map_or(pose.position, |t| t.publish.position);
        if restored.dw184.get(5).copied().unwrap_or(0) != 0 {
            final_position = restored.position;
        }
        ScriptPathRestorePose {
            position: final_position,
            yaw: pose.yaw,
        }
        .ensure_finite()?;
        Ok(Self {
            transfer,
            object: ScriptPathObject::restored_for_node(restored),
            final_position,
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct ScriptLoadedModel {
    pub kind: u32,
    pub bounds: Option<ScriptPathBox>,
}

pub(super) struct ScriptInitialLayer {
    pub width: usize,
    pub height: usize,
    pub origin: (f32, f32),
    pub clearances: Vec<u8>,
}

#[derive(Debug)]
pub struct ScriptInitialObject {
    pub predicate: ScriptPathObject,
    pub model_kind: u32,
    pub model_box: Option<ScriptPathBox>,
    pub footprint: Option<ScriptPathFootprint>,
    pub trigger_rectangle: Option<[i32; 4]>,
}

/// Frozen object-registration state before restoration, queued actions or actor updates.
#[derive(Debug)]
pub struct ScriptInitialNavigation {
    grids: Vec<ScriptPathOccupancy>,
    clearances: Vec<Vec<u8>>,
    objects: Vec<Option<ScriptInitialObject>>,
}

impl ScriptInitialNavigation {
    pub(super) fn new(
        nodes: &[ScnNode],
        models: &[Option<ScriptLoadedModel>],
        layers: Vec<ScriptInitialLayer>,
        scene: (&str, &str),
    ) -> Result<Self> {
        ensure!(
            nodes.len() <= 255,
            "PAL3 initial navigation exceeds verified slot range"
        );
        ensure!(
            models.len() == nodes.len(),
            "PAL3 initial model count mismatch"
        );
        ensure!(
            !layers.is_empty() && layers.len() <= 2,
            "Unverified PAL3 navigation layer count"
        );
        let mut objects: Vec<_> = (0..nodes.len()).map(|_| None).collect();
        let mut grids = Vec::with_capacity(layers.len());
        let mut clearances = Vec::with_capacity(layers.len());
        for (layer, input) in layers.into_iter().enumerate() {
            let mut grid = ScriptPathOccupancy::new(input.width, input.height)?;
            ensure!(
                input.clearances.len() == input.width * input.height,
                "PAL3 initial clearance dimensions mismatch"
            );
            for (slot, node) in nodes.iter().enumerate() {
                if node.nav_layer as u8 as usize != layer {
                    continue;
                }
                let model = models[slot]
                    .as_ref()
                    .context("PAL3 object model loading is incomplete")?;
                let plan = ScriptPathRegistration::initial_for_node(node)
                    .with_context(|| format!("PAL3 initial object slot {slot}"))?;
                ensure!(
                    !(plan.object.kind == 24 && node.ladder_nav_coord1.1 == 1),
                    "PAL3 inventory-owned type24 activity is unbound at slot {slot}"
                );
                let mut footprint = None;
                if plan.model_footprint
                    && !node.name.eq_ignore_ascii_case("g01.cvd")
                    && !(model.kind == 4 && node.name == "+4")
                {
                    ensure!(
                        matches!(model.kind, 2 | 3),
                        "Unverified PAL3 model kind {} at slot {slot}",
                        model.kind
                    );
                    let local = model.bounds.as_ref().with_context(|| {
                        format!("Missing native PAL3 model cache at slot {slot}")
                    })?;
                    // Native D8BEC4 starts at 12, independently of the legacy NAV block sizes.
                    footprint = local
                        .at_pose(node, node.position, node.rotation, 0.)?
                        .footprint(node, model.kind, input.origin, 12., scene)?;
                    if let Some(footprint) = &mut footprint {
                        footprint.publish(&mut grid, slot as u8)?;
                    }
                }
                let mut trigger_rectangle = plan.trigger_rectangle;
                if let Some(rectangle) = &mut trigger_rectangle {
                    grid.write_rectangle(rectangle, slot as u8);
                }
                objects[slot] = Some(ScriptInitialObject {
                    predicate: plan.object,
                    model_kind: model.kind,
                    model_box: model.bounds.clone(),
                    footprint,
                    trigger_rectangle,
                });
            }
            grids.push(grid);
            clearances.push(input.clearances);
        }
        Ok(Self {
            grids,
            clearances,
            objects,
        })
    }

    pub fn object(&self, source_ordinal: usize) -> Option<&ScriptInitialObject> {
        self.objects.get(source_ordinal)?.as_ref()
    }

    pub fn cell(&self, layer: usize, x: i32, z: i32) -> Option<ScriptPathCell> {
        let grid = self.grids.get(layer)?;
        if x < 0 || z < 0 || x as usize >= grid.width || z as usize >= grid.height {
            return None;
        }
        let clearance = self.clearances[layer][z as usize * grid.width + x as usize];
        let object = grid
            .object_at((x, z))
            .map(|slot| self.objects[slot as usize].as_ref().unwrap().predicate);
        Some(ScriptPathCell::from_object(clearance, object))
    }
}

#[derive(Debug)]
pub struct ScriptPathOccupancy {
    width: usize,
    height: usize,
    cells: Vec<u8>,
}

impl ScriptPathOccupancy {
    pub fn new(width: usize, height: usize) -> Result<Self> {
        ensure!(
            width > 0 && height > 0 && width <= i32::MAX as usize && height <= i32::MAX as usize,
            "Invalid PAL3 occupancy dimensions"
        );
        let count = width
            .checked_mul(height)
            .context("PAL3 occupancy dimensions overflow")?;
        let mut cells = Vec::new();
        cells.try_reserve_exact(count)?;
        cells.resize(count, u8::MAX);
        Ok(Self {
            width,
            height,
            cells,
        })
    }

    /// Native 420320 clamps the caller's inclusive rectangle and overwrites all covered slots.
    pub fn write_rectangle(&mut self, rectangle: &mut [i32; 4], slot: u8) {
        self.clip_rectangle(rectangle);
        for z in rectangle[1]..=rectangle[3] {
            for x in rectangle[0]..=rectangle[2] {
                self.cells[z as usize * self.width + x as usize] = slot;
            }
        }
    }

    fn clip_rectangle(&self, rectangle: &mut [i32; 4]) {
        rectangle[0] = rectangle[0].max(0);
        rectangle[1] = rectangle[1].max(0);
        rectangle[2] = rectangle[2].min(self.width as i32 - 1);
        rectangle[3] = rectangle[3].min(self.height as i32 - 1);
    }

    pub fn write_circle(&mut self, (x, z): Coord, radius: i32, slot: u8) {
        let mut rectangle = [
            x.wrapping_sub(radius),
            z.wrapping_sub(radius),
            x.wrapping_add(radius),
            z.wrapping_add(radius),
        ];
        self.clip_rectangle(&mut rectangle);
        let squared_radius = radius.wrapping_mul(radius);
        for cell_z in rectangle[1]..=rectangle[3] {
            for cell_x in rectangle[0]..=rectangle[2] {
                let dx = x.wrapping_sub(cell_x);
                let dz = z.wrapping_sub(cell_z);
                let squared = dx.wrapping_mul(dx).wrapping_add(dz.wrapping_mul(dz));
                if squared <= squared_radius {
                    self.cells[cell_z as usize * self.width + cell_x as usize] = slot;
                }
            }
        }
    }

    pub fn object_at(&self, (x, z): Coord) -> Option<u8> {
        if x < 0 || z < 0 || x as usize >= self.width || z as usize >= self.height {
            return None;
        }
        let slot = self.cells[z as usize * self.width + x as usize];
        (slot != u8::MAX).then_some(slot)
    }

    pub fn write_polygon(&mut self, vertices: [Coord; 4], slot: u8) -> Result<()> {
        let (min_x, max_x) = polygon_x_span(vertices)?;
        for x in min_x.max(0)..max_x.min(self.width as i32) {
            if let Some((min_z, max_z)) = polygon_span(vertices, x) {
                for z in min_z.max(0)..max_z.min(self.height as i32) {
                    self.cells[z as usize * self.width + x as usize] = slot;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn script_polygon_contains(vertices: [Coord; 4], (x, z): Coord) -> Result<bool> {
    let (min_x, max_x) = polygon_x_span(vertices)?;
    Ok(x >= min_x
        && x < max_x
        && polygon_span(vertices, x).is_some_and(|(min_z, max_z)| z >= min_z && z < max_z))
}

fn polygon_x_span(vertices: [Coord; 4]) -> Result<(i32, i32)> {
    ensure!(
        vertices
            .iter()
            .all(|(x, z)| (-60000..=60000).contains(x) && (-60000..=60000).contains(z)),
        "PAL3 occupancy polygon exceeds native scan bounds"
    );
    Ok(occupancy_span(
        vertices.iter().map(|p| p.0).min().unwrap(),
        vertices.iter().map(|p| p.0).max().unwrap(),
    ))
}

fn occupancy_span(a: i32, b: i32) -> (i32, i32) {
    let min = a.min(b);
    let max = a.max(b);
    if max - min < 4 {
        let center = f64::from(min + max) * 0.5;
        ((center - 2.5) as i32, (center + 2.5) as i32)
    } else {
        (min, max)
    }
}

fn polygon_span(vertices: [Coord; 4], x: i32) -> Option<(i32, i32)> {
    let mut hits = [0; 4];
    let mut count = 0;
    for i in 0..4 {
        let a = vertices[i];
        let b = vertices[(i + 1) % 4];
        if a.0 == b.0 {
            if x == a.0 {
                return Some(occupancy_span(a.1, b.1));
            }
        } else if x > a.0.min(b.0) && x <= a.0.max(b.0) {
            let hit = polygon_edge_hit(a, b, x);
            if hit >= a.1.min(b.1) && hit <= a.1.max(b.1) {
                hits[count] = hit;
                count += 1;
            }
        }
    }
    (count == 2).then(|| occupancy_span(hits[0], hits[1]))
}

// Bounded coordinates fit exact fixed-point arithmetic with 80 fractional bits;
// each original x87 operation rounds to a 64-bit significand, not f64's 53 bits.
fn polygon_edge_hit(a: Coord, b: Coord, x: i32) -> i32 {
    const UNIT: i128 = 1 << 80;
    let numerator = i128::from(b.1 - a.1) * UNIT;
    let denominator = i128::from(b.0 - a.0);
    let truncated = numerator / denominator;
    let shift = (128 - truncated.unsigned_abs().leading_zeros()).saturating_sub(64);
    let step = 1_i128 << shift;
    let slope = rounded_quotient(numerator, denominator * step) * step;
    let intercept =
        extended_round(i128::from(a.1) * UNIT - extended_round(i128::from(a.0) * slope));
    let projected = extended_round(intercept + extended_round(i128::from(x) * slope));
    (extended_round(projected + UNIT / 2) / UNIT) as i32
}

fn extended_round(value: i128) -> i128 {
    let shift = (128 - value.unsigned_abs().leading_zeros()).saturating_sub(64);
    let step = 1_i128 << shift;
    rounded_quotient(value, step) * step
}

fn rounded_quotient(numerator: i128, denominator: i128) -> i128 {
    let n = numerator.abs();
    let d = denominator.abs();
    let quotient = n / d;
    let remainder = n % d;
    let rounded =
        quotient + i128::from(remainder * 2 > d || remainder * 2 == d && quotient & 1 != 0);
    if numerator.signum() == denominator.signum() {
        rounded
    } else {
        -rounded
    }
}

impl ScriptPathCell {
    pub fn from_object(clearance: u8, object: Option<ScriptPathObject>) -> Self {
        let terrain = clearance > 1;
        let walkable = match object.filter(|object| object.active) {
            None => terrain,
            Some(object) => {
                if matches!(object.kind, 5 | 7 | 19 | 22 | 34 | 37 | 38 | 40)
                    || object.kind == 11 && object.substate == 1
                {
                    terrain || object.pass_state
                } else {
                    terrain && object.pass_state
                }
            }
        };
        Self {
            walkable,
            clearance,
        }
    }
}

/// Native 4215b0 grid visibility, using the same occupancy predicate as path search.
pub fn script_line_visible(
    start: Coord,
    end: Coord,
    mut cell: impl FnMut(Coord) -> Option<ScriptPathCell>,
) -> bool {
    if !cell(start).is_some_and(|cell| cell.walkable)
        || !cell(end).is_some_and(|cell| cell.walkable)
    {
        return false;
    }
    let dx = (i64::from(end.0) - i64::from(start.0)).abs();
    let dz = (i64::from(end.1) - i64::from(start.1)).abs();
    let step_x = if end.0 >= start.0 { 1 } else { -1 };
    let step_z = if end.1 >= start.1 { 1 } else { -1 };
    let steep = dz > dx;
    let major = dx.max(dz);
    let minor = dx.min(dz);
    let mut error = 2 * minor - major;
    let mut position = start;
    for _ in 0..major {
        if !cell(position).is_some_and(|cell| cell.walkable) {
            return false;
        }
        if error >= 0 {
            if steep {
                position.0 += step_x;
            } else {
                position.1 += step_z;
            }
            error -= 2 * major;
        }
        if steep {
            position.1 += step_z;
        } else {
            position.0 += step_x;
        }
        error += 2 * minor;
    }
    true
}

struct Node {
    position: Coord,
    cost: f64,
    g: f32,
    h: f32,
    f: f32,
    parent: Option<usize>,
    children: Vec<usize>,
    closed: bool,
}

fn distance(a: Coord, b: Coord) -> Result<f64> {
    let x = i64::from(a.0) - i64::from(b.0);
    let z = i64::from(a.1) - i64::from(b.1);
    let squared = i128::from(x) * i128::from(x) + i128::from(z) * i128::from(z);
    ensure!(
        squared <= i128::from(i32::MAX),
        "PAL3 path coordinates exceed the verified distance range"
    );
    Ok((squared as f64).sqrt())
}

fn clearance_cost(clearance: u8) -> Result<f64> {
    match clearance {
        0 | 1 | 4..=7 => Ok(1.),
        2 => Ok(1.5),
        3 => Ok(1.25),
        _ => bail!("Unsupported PAL3 path clearance {clearance}"),
    }
}

fn key(position: Coord) -> i32 {
    position.1.wrapping_mul(512).wrapping_add(position.0)
}

fn node(
    position: Coord,
    cost: f64,
    g: f32,
    parent: Option<usize>,
    end: Coord,
    heuristic_cost: f64,
) -> Result<Node> {
    let h = distance(position, end)? * heuristic_cost;
    Ok(Node {
        position,
        cost,
        g,
        h: h as f32,
        f: (h + f64::from(g)) as f32,
        parent,
        children: Vec::with_capacity(8),
        closed: false,
    })
}

fn propagate(nodes: &mut [Node], root: usize) -> Result<()> {
    let mut pending = vec![root];
    while let Some(parent) = pending.pop() {
        for i in 0..nodes[parent].children.len() {
            let child = nodes[parent].children[i];
            let g = distance(nodes[parent].position, nodes[child].position)? * nodes[child].cost
                + f64::from(nodes[parent].g);
            // Native 401632 keeps the unspilled x87 sum for both comparison and f.
            if g < f64::from(nodes[child].g) {
                nodes[child].g = g as f32;
                nodes[child].f = (g + f64::from(nodes[child].h)) as f32;
                nodes[child].parent = Some(parent);
                pending.push(child);
            }
        }
    }
    Ok(())
}

/// Grid search only, without native endpoint adjustment or world-coordinate conversion.
/// Occupancy and raw clearance are separate native inputs.
pub fn find_script_path(
    start: Coord,
    end: Coord,
    cell: impl Fn(Coord) -> Option<ScriptPathCell>,
) -> Result<Option<Vec<Coord>>> {
    let Some(first) = cell(start).filter(|cell| cell.walkable) else {
        return Ok(None);
    };
    let heuristic_cost = clearance_cost(cell(end).map_or(0, |cell| cell.clearance))?;
    let mut nodes = vec![node(
        start,
        clearance_cost(first.clearance)?,
        0.,
        None,
        end,
        heuristic_cost,
    )?];
    let mut indices = HashMap::from([(key(start), 0)]);
    let mut open = vec![0];
    let mut closest: Option<usize> = None;
    let mut iterations = 1;
    while !open.is_empty() {
        let current = open.remove(0);
        nodes[current].closed = true;
        if iterations > 300 {
            break;
        }
        if key(nodes[current].position) == key(end) {
            closest = Some(current);
            break;
        }
        if closest.is_none_or(|old| nodes[current].h < nodes[old].h) {
            closest = Some(current);
        }
        for (x, z) in [
            (0, -1),
            (0, 1),
            (-1, 0),
            (1, 0),
            (-1, -1),
            (1, 1),
            (1, -1),
            (-1, 1),
        ] {
            let position = (
                nodes[current].position.0.wrapping_add(x),
                nodes[current].position.1.wrapping_add(z),
            );
            let Some(info) = cell(position).filter(|cell| cell.walkable) else {
                continue;
            };
            let cost = clearance_cost(info.clearance)?;
            let g = (distance(nodes[current].position, position)? * cost
                + f64::from(nodes[current].g)) as f32;
            if let Some(&next) = indices.get(&key(position)) {
                ensure!(
                    nodes[next].position == position,
                    "PAL3 path coordinates alias the native 512-column key"
                );
                nodes[current].children.push(next);
                if g < nodes[next].g {
                    nodes[next].g = g;
                    nodes[next].f = (f64::from(g) + f64::from(nodes[next].h)) as f32;
                    nodes[next].parent = Some(current);
                    // Native does not reorder an improved open node or reopen a closed one.
                    if nodes[next].closed {
                        propagate(&mut nodes, next)?;
                    }
                }
            } else {
                let next = nodes.len();
                let new = node(position, cost, g, Some(current), end, heuristic_cost)?;
                // Native 401560 inserts before equal priorities.
                let index = open
                    .iter()
                    .position(|&old| nodes[old].f >= new.f)
                    .unwrap_or(open.len());
                nodes.push(new);
                indices.insert(key(position), next);
                nodes[current].children.push(next);
                open.insert(index, next);
            }
        }
        iterations += 1;
    }
    let mut path = vec![];
    while let Some(index) = closest {
        path.push(nodes[index].position);
        closest = nodes[index].parent;
    }
    path.reverse();
    path.truncate(256);
    Ok((path.len() > 1).then_some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_visibility_checks_endpoints_first_and_same_cell_twice() {
        let mut queries = vec![];
        assert!(!script_line_visible((0, 0), (2, 1), |position| {
            queries.push(position);
            Some(ScriptPathCell::from_object(
                if position == (2, 1) { 0 } else { 2 },
                None,
            ))
        }));
        assert_eq!(queries, [(0, 0), (2, 1)]);
        queries.clear();
        assert!(script_line_visible((0, 0), (0, 0), |position| {
            queries.push(position);
            Some(ScriptPathCell::from_object(2, None))
        }));
        assert_eq!(queries, [(0, 0), (0, 0)]);
    }

    #[test]
    fn script_visibility_ties_are_directional_and_do_not_check_orthogonal_neighbors() {
        let cell = |position| {
            Some(ScriptPathCell::from_object(
                if position == (1, 0) { 0 } else { 2 },
                None,
            ))
        };
        assert!(script_line_visible((0, 0), (2, 1), cell));
        assert!(!script_line_visible((2, 1), (0, 0), cell));
        assert!(script_line_visible((0, 0), (1, 1), |position| {
            Some(ScriptPathCell::from_object(
                if matches!(position, (0, 1) | (1, 0)) {
                    0
                } else {
                    2
                },
                None,
            ))
        }));
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_VISIBILITY_ORACLE from original 4215b0/421020"]
    fn script_visibility_matches_original_traces_and_occupancy_predicates() {
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct Object {
            active: bool,
            kind: u8,
            pass_state: bool,
            substate: u32,
        }
        #[derive(Deserialize)]
        struct Case {
            start: [i32; 2],
            end: [i32; 2],
            width: i32,
            height: i32,
            clearances: Vec<u8>,
            occupied: Vec<[i32; 2]>,
            object: Option<Object>,
            visible: bool,
            queries: Vec<[i32; 2]>,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_VISIBILITY_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.into_iter().enumerate() {
            let object = case.object.map(|object| ScriptPathObject {
                active: object.active,
                kind: object.kind,
                pass_state: object.pass_state,
                substate: object.substate,
            });
            let mut queries = vec![];
            let visible = script_line_visible(
                (case.start[0], case.start[1]),
                (case.end[0], case.end[1]),
                |(x, z)| {
                    queries.push([x, z]);
                    if x < 0 || z < 0 || x >= case.width || z >= case.height {
                        return None;
                    }
                    Some(ScriptPathCell::from_object(
                        case.clearances[(z * case.width + x) as usize],
                        case.occupied.contains(&[x, z]).then_some(object).flatten(),
                    ))
                },
            );
            assert_eq!(visible, case.visible, "visibility {index}");
            assert_eq!(queries, case.queries, "visibility query order {index}");
        }
    }

    fn native_initial_fixture(
        case: &serde_json::Value,
        scene: (&str, &str),
    ) -> (Vec<ScnNode>, ScriptInitialNavigation) {
        let rectangle =
            |v: &serde_json::Value| std::array::from_fn(|i| v[i].as_i64().unwrap() as i32);
        let mut nodes = vec![];
        let mut models = vec![];
        for input in case["nodes"].as_array().unwrap() {
            let mut node = crate::openpal3::scene::mechanism_tests::node(
                input["id"].as_u64().unwrap() as u16,
                input["kind"].as_u64().unwrap() as u16,
                u16::MAX,
            );
            node.name = input["name"].as_str().unwrap().into();
            node.active = input["active"].as_u64().unwrap() as u8;
            node.switch_state = input["switched"].as_u64().unwrap() as u8;
            node.nav_layer = input["layer"].as_u64().unwrap() as u16;
            node.w24 = input["flags"].as_u64().unwrap() as u16;
            node.ladder_nav_coord1.0 = input["substate"].as_u64().unwrap() as i32;
            node.ladder_nav_coord2.1 = input["parameter"].as_u64().unwrap() as i32;
            let [x1, z1, x2, z2] = rectangle(&input["authored"]);
            node.nav_trigger_coord_min = (x1, z1);
            node.nav_trigger_coord_max = (x2, z2);
            node.position = radiance::math::Vec3::new(
                input["position"][0].as_f64().unwrap() as f32,
                input["position"][1].as_f64().unwrap() as f32,
                input["position"][2].as_f64().unwrap() as f32,
            );
            node.rotation = input["yaw"].as_f64().unwrap() as f32;
            node.dw184 = vec![(input["pitch"].as_f64().unwrap() as f32).to_bits()];
            let kind = input["model_kind"].as_u64().unwrap() as u32;
            let mut transform = radiance::math::Mat44::new_zero();
            for row in 0..4 {
                for column in 0..4 {
                    transform[row][column] =
                        f32::from_bits(input["matrix"][column * 4 + row].as_u64().unwrap() as u32);
                }
            }
            let size: [f32; 3] =
                std::array::from_fn(|i| f32::from_bits(input["size"][i].as_u64().unwrap() as u32));
            models.push(Some(ScriptLoadedModel {
                kind,
                bounds: (kind != 4).then_some(ScriptPathBox {
                    transform,
                    size: radiance::math::Vec3::new(size[0], size[1], size[2]),
                }),
            }));
            nodes.push(node);
        }
        let layers = case["layers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|layer| ScriptInitialLayer {
                width: 8,
                height: 8,
                origin: (
                    layer["origin"][0].as_f64().unwrap() as f32,
                    layer["origin"][1].as_f64().unwrap() as f32,
                ),
                clearances: layer["clearances"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap() as u8)
                    .collect(),
            })
            .collect();
        let snapshot = ScriptInitialNavigation::new(&nodes, &models, layers, scene).unwrap();
        (nodes, snapshot)
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_INITIAL_GRID_ORACLE from local original cached-model registration"]
    fn initial_navigation_matches_original_cached_model_grids() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_INITIAL_GRID_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let rectangle =
            |v: &serde_json::Value| std::array::from_fn(|i| v[i].as_i64().unwrap() as i32);
        for case in native["cases"].as_array().unwrap() {
            let (nodes, snapshot) = native_initial_fixture(case, ("fixture", "x"));
            for (slot, node) in nodes.iter().enumerate() {
                if node.nav_layer as u8 >= 2 {
                    assert!(snapshot.object(slot).is_none());
                    assert_eq!(case["final"][slot]["slot"], 255);
                    continue;
                }
                let object = snapshot.object(slot).unwrap();
                assert_eq!(
                    object.predicate.pass_state,
                    case["final"][slot]["pass_state"] == true
                );
                assert_eq!(case["final"][slot]["slot"], slot);
                assert_eq!(
                    serde_json::json!(
                        object
                            .trigger_rectangle
                            .unwrap_or_else(|| rectangle(&case["nodes"][slot]["authored"]))
                    ),
                    case["final"][slot]["authored"]
                );
                assert_eq!(
                    serde_json::json!(
                        object
                            .footprint
                            .as_ref()
                            .map(|f| f.bounds)
                            .unwrap_or([0; 4])
                    ),
                    case["final"][slot]["footprint"]
                );
            }
            for layer in 0..2 {
                for z in 0..8 {
                    for x in 0..8 {
                        let index = (z * 8 + x) as usize;
                        assert_eq!(
                            snapshot.grids[layer].object_at((x, z)).unwrap_or(255),
                            case["grids"][layer][index].as_u64().unwrap() as u8
                        );
                        let cell = snapshot.cell(layer, x, z).unwrap();
                        assert_eq!(cell.walkable, case["walkable"][layer][index] == true);
                        assert_eq!(
                            cell.clearance,
                            case["layers"][layer]["clearances"][index].as_u64().unwrap() as u8
                        );
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_GRID_ORACLE from local original queued footprint histories"]
    fn queued_navigation_matches_original_shaped_grid_histories() {
        use super::super::{ScriptObjectEvent, ScriptObjectQueue, ScriptObjectTask};
        use radiance::math::Vec3;

        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_GRID_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let scene = (
                case["scene"][0].as_str().unwrap(),
                case["scene"][1].as_str().unwrap(),
            );
            let (nodes, initial) = native_initial_fixture(&case["initial"], scene);
            // Test-only mutable composition, not a live-scene snapshot mutation API.
            let ScriptInitialNavigation {
                mut grids,
                clearances,
                mut objects,
            } = initial;
            let slot = case["slot"].as_u64().unwrap() as usize;
            let node = &nodes[slot];
            let layer = node.nav_layer as u8 as usize;
            let origin = &case["initial"]["layers"][layer]["origin"];
            let origin = (
                origin[0].as_f64().unwrap() as f32,
                origin[1].as_f64().unwrap() as f32,
            );
            if case["overlay"] == true {
                grids[layer].write_rectangle(&mut [0, 0, 7, 7], 1);
            }
            let mut queue = ScriptObjectQueue::default();
            let float = |value: &serde_json::Value| f32::from_bits(value.as_u64().unwrap() as u32);
            for input in case["tasks"].as_array().unwrap() {
                let value = input["value"].as_u64().unwrap() as u32;
                queue
                    .push(match input["kind"].as_u64().unwrap() {
                        9 => ScriptObjectTask::Footprint(value),
                        10 => ScriptObjectTask::PassState(value),
                        17 => ScriptObjectTask::Activity(value),
                        20 => ScriptObjectTask::Wait {
                            duration: float(&input["duration"]),
                            elapsed: float(&input["elapsed"]),
                        },
                        kind => panic!("Unverified object task {kind}"),
                    })
                    .unwrap();
            }
            let mut position = node.position;
            let mut yaw = node.rotation;
            let mut roll = 0.;
            for (frame_index, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
                if !frame["pose"].is_null() {
                    let pose = &frame["pose"];
                    position = Vec3::new(
                        float(&pose["position"][0]),
                        float(&pose["position"][1]),
                        float(&pose["position"][2]),
                    );
                    yaw = float(&pose["yaw"]);
                    roll = float(&pose["roll"]);
                }
                let mut apply = |event| -> Result<()> {
                    let object = objects[slot].as_mut().unwrap();
                    match event {
                        ScriptObjectEvent::PassState(value) => {
                            object.predicate.pass_state = value != 0
                        }
                        ScriptObjectEvent::Activity(value) => object.predicate.active = value != 0,
                        ScriptObjectEvent::Footprint(remove) => {
                            if !node.name.eq_ignore_ascii_case("g01.cvd")
                                && !(object.model_kind == 4 && node.name == "+4")
                            {
                                let mut footprint = object
                                    .model_box
                                    .as_ref()
                                    .unwrap()
                                    .at_pose(node, position, yaw, roll)?
                                    .footprint(node, object.model_kind, origin, 12., scene)?
                                    .unwrap();
                                footprint.publish(
                                    &mut grids[layer],
                                    if remove == 0 { slot as u8 } else { 255 },
                                )?;
                                object.footprint = Some(footprint);
                            }
                        }
                    }
                    Ok(())
                };
                if frame["delta"].is_null() {
                    queue.drain(&mut apply).unwrap();
                } else {
                    queue
                        .advance_wait(float(&frame["delta"]), &mut apply)
                        .unwrap();
                }
                let object = objects[slot].as_ref().unwrap();
                assert_eq!(
                    frame["active"].as_u64().unwrap() != 0,
                    object.predicate.active
                );
                assert_eq!(
                    frame["pass_state"].as_u64().unwrap() != 0,
                    object.predicate.pass_state
                );
                assert_eq!(
                    frame["bounds"],
                    serde_json::json!(
                        object
                            .footprint
                            .as_ref()
                            .map(|f| f.bounds)
                            .unwrap_or([0; 4])
                    ),
                    "case {case_index}, frame {frame_index}, bounds"
                );
                for layer in 0..2 {
                    for z in 0..8 {
                        for x in 0..8 {
                            let index = (z * 8 + x) as usize;
                            let owner = grids[layer].object_at((x, z));
                            assert_eq!(
                                frame["grids"][layer][index],
                                owner.unwrap_or(255),
                                "case {case_index}, frame {frame_index}, layer {layer}, ({x},{z})"
                            );
                            let cell = ScriptPathCell::from_object(
                                clearances[layer][index],
                                owner
                                    .map(|slot| objects[slot as usize].as_ref().unwrap().predicate),
                            );
                            assert_eq!(
                                frame["walkable"][layer][index], cell.walkable,
                                "case {case_index}, frame {frame_index}, layer {layer}, ({x},{z}) passability"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_RESTORE_POSITION_ORACLE from original type33 restoration"]
    fn position_only_restoration_preserves_original_grids_and_predicates() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_RESTORE_POSITION_ORACLE").unwrap())
                .unwrap(),
        )
        .unwrap();
        for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let (nodes, initial) = native_initial_fixture(&case["initial"], ("fixture", "x"));
            let slot = case["slot"].as_u64().unwrap() as usize;
            let bytes: Vec<u8> = case["source"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as u8)
                .collect();
            let restored = crate::openpal3::loaders::scn_loader::read_script_node_fixture(&bytes);
            let plan = ScriptPathPositionRestoration::new(&nodes[slot], &restored).unwrap();
            assert!(case["footprints"].as_array().unwrap().is_empty());
            assert_eq!(
                case["position"],
                serde_json::json!([
                    plan.position.x.to_bits(),
                    plan.position.y.to_bits(),
                    plan.position.z.to_bits()
                ])
            );
            let ScriptInitialNavigation {
                grids,
                clearances,
                mut objects,
            } = initial;
            objects[slot].as_mut().unwrap().predicate = plan.object;
            for layer in 0..2 {
                for z in 0..8 {
                    for x in 0..8 {
                        let index = (z * 8 + x) as usize;
                        let owner = grids[layer].object_at((x, z));
                        assert_eq!(case["grids"][layer][index], owner.unwrap_or(255));
                        let cell = ScriptPathCell::from_object(
                            clearances[layer][index],
                            owner.map(|slot| objects[slot as usize].as_ref().unwrap().predicate),
                        );
                        assert_eq!(
                            case["walkable"][layer][index], cell.walkable,
                            "case {case_index}, layer {layer}, ({x},{z})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_RESTORE_ORACLE from local original object restoration"]
    fn restored_navigation_matches_original_shaped_grids() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_RESTORE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let position_bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
        for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let scene = ("fixture", "x");
            let (nodes, initial) = native_initial_fixture(&case["initial"], scene);
            let slot = case["slot"].as_u64().unwrap() as usize;
            let bytes: Vec<u8> = case["source"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as u8)
                .collect();
            let restored = crate::openpal3::loaders::scn_loader::read_script_node_fixture(&bytes);
            let plan = ScriptPathRestoration::new(
                &nodes[slot],
                &restored,
                nodes[slot].position,
                case["state"][0x1c].as_u64().unwrap() as u8,
            )
            .unwrap();
            let ScriptInitialNavigation {
                mut grids,
                clearances,
                mut objects,
            } = initial;
            objects[slot].as_mut().unwrap().predicate = plan.object;
            let layer = restored.nav_layer as u8 as usize;
            let origin = &case["initial"]["layers"][layer]["origin"];
            let origin = (
                origin[0].as_f64().unwrap() as f32,
                origin[1].as_f64().unwrap() as f32,
            );
            for (step, pose) in [plan.erase, plan.publish].into_iter().enumerate() {
                let expected = &case["footprints"][step];
                assert_eq!(
                    expected["position"],
                    serde_json::json!(position_bits(pose.position))
                );
                assert_eq!(expected["yaw"], pose.yaw.to_bits());
                assert_eq!(expected["remove"], u8::from(step == 0));
                let object = objects[slot].as_mut().unwrap();
                let mut footprint = object
                    .model_box
                    .as_ref()
                    .unwrap()
                    .at_pose(&restored, pose.position, pose.yaw, 0.)
                    .unwrap()
                    .footprint(&restored, object.model_kind, origin, 12., scene)
                    .unwrap()
                    .unwrap();
                footprint
                    .publish(&mut grids[layer], if step == 0 { 255 } else { slot as u8 })
                    .unwrap();
                assert_eq!(expected["bounds"], serde_json::json!(footprint.bounds));
                for layer in 0..2 {
                    for z in 0..8 {
                        for x in 0..8 {
                            assert_eq!(
                                expected["grids"][layer][(z * 8 + x) as usize],
                                grids[layer].object_at((x, z)).unwrap_or(255),
                                "case {case_index}, step {step}, layer {layer}, ({x},{z})"
                            );
                        }
                    }
                }
            }
            assert_eq!(
                case["position"],
                serde_json::json!(position_bits(plan.final_position))
            );
            assert_eq!(case["yaw"], plan.publish.yaw.to_bits());
            for layer in 0..2 {
                for z in 0..8 {
                    for x in 0..8 {
                        let index = (z * 8 + x) as usize;
                        let owner = grids[layer].object_at((x, z));
                        assert_eq!(case["grids"][layer][index], owner.unwrap_or(255));
                        let cell = ScriptPathCell::from_object(
                            clearances[layer][index],
                            owner.map(|slot| objects[slot as usize].as_ref().unwrap().predicate),
                        );
                        assert_eq!(
                            case["walkable"][layer][index], cell.walkable,
                            "case {case_index}, layer {layer}, ({x},{z}) passability"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn restoration_keeps_single_waypoint_and_post_publication_position_separate() {
        let initial = crate::openpal3::scene::mechanism_tests::node(91, 5, u16::MAX);
        let mut restored = initial.clone();
        restored.active = 0;
        restored.w24 = 0xa5;
        restored.position = Vec3::new(60., 17., -12.);
        restored.d84 = 1;
        restored.b88 = [-24f32, 13., 48.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        assert!(restored.path_waypoints.is_empty());
        restored.dw184 = vec![0; 6];
        restored.dw184[5] = 1;
        let plan = ScriptPathRestoration::new(&initial, &restored, initial.position, 3).unwrap();
        assert!(!plan.object.active);
        assert!(!plan.object.pass_state);
        assert_eq!(plan.publish.position.x, -24.);
        assert_eq!(plan.final_position.x, 60.);
        restored.ladder_nav_coord1.0 = 1;
        let plan = ScriptPathRestoration::new(&initial, &restored, initial.position, 3).unwrap();
        assert_eq!(plan.publish.position.x, 60.);

        let mut initial = initial;
        initial.node_type = 7;
        initial.rotation = 15.;
        restored.node_type = 7;
        restored.rotation = -31.;
        let current = Vec3::new(12., 3., 24.);
        let plan = ScriptPathRestoration::new(&initial, &restored, current, 0).unwrap();
        assert_eq!(plan.erase.yaw, 15.);
        assert_eq!(plan.publish.yaw, -31.);
        assert_eq!(plan.publish.position.x, 12.);
        assert_eq!(plan.final_position.x, 60.);
    }

    #[test]
    fn restoration_type34_uses_saved_pose_without_path_or_initial_yaw() {
        let mut initial = crate::openpal3::scene::mechanism_tests::node(91, 34, u16::MAX);
        initial.rotation = f32::NAN;
        let mut restored = initial.clone();
        restored.position = Vec3::new(60., 17., -12.);
        restored.rotation = -31.;
        restored.d84 = 0;
        restored.b88.clear();
        restored.active = 0;
        restored.w24 = 0xffa5;
        let current = Vec3::new(12., 3., 24.);
        for work in [0, 3, 255] {
            let plan = ScriptPathRestoration::new(&initial, &restored, current, work).unwrap();
            assert_eq!(plan.erase.position.x, 12.);
            assert_eq!(plan.erase.position.y, 3.);
            assert_eq!(plan.erase.yaw, -31.);
            assert_eq!(plan.publish.position.x, 60.);
            assert_eq!(plan.final_position.y, 17.);
            assert!(!plan.object.active);
            assert!(plan.object.pass_state);
        }
        restored.position.z = f32::NAN;
        assert!(ScriptPathRestoration::new(&initial, &restored, current, 0).is_err());
    }

    #[test]
    fn position_only_restoration_ignores_unused_pose_and_rejects_unverified_identity() {
        let mut initial = crate::openpal3::scene::mechanism_tests::node(91, 33, u16::MAX);
        initial.position.x = f32::NAN;
        initial.rotation = f32::NAN;
        let mut restored = initial.clone();
        restored.position = Vec3::new(60., 17., -12.);
        restored.active = 0;
        restored.w24 = 0xffa5;
        restored.d84 = 0;
        restored.b88.clear();
        let plan = ScriptPathPositionRestoration::new(&initial, &restored).unwrap();
        assert_eq!(plan.position.x, 60.);
        assert!(!plan.object.active);
        assert!(plan.object.pass_state);
        restored.node_type = 34;
        assert!(ScriptPathPositionRestoration::new(&initial, &restored).is_err());
        restored.node_type = 33;
        restored.nav_layer ^= 1;
        assert!(ScriptPathPositionRestoration::new(&initial, &restored).is_ok());
        restored.nav_layer = initial.nav_layer;
        restored.position.z = f32::NAN;
        assert!(ScriptPathPositionRestoration::new(&initial, &restored).is_err());
    }

    #[test]
    fn restoration_rejects_unverified_kinds_layers_and_endpoints() {
        let initial = crate::openpal3::scene::mechanism_tests::node(91, 5, u16::MAX);
        let mut restored = initial.clone();
        for count in [0, 17] {
            restored.d84 = count;
            assert!(ScriptPathRestoration::new(&initial, &restored, initial.position, 3).is_err());
        }
        restored.d84 = 1;
        restored.b88.clear();
        assert!(ScriptPathRestoration::new(&initial, &restored, initial.position, 3).is_err());
        restored.nav_layer = initial.nav_layer ^ 1;
        assert!(ScriptPathRestoration::new(&initial, &restored, initial.position, 0).is_err());
        restored.nav_layer = initial.nav_layer;
        restored.node_type = 37;
        assert!(ScriptPathRestoration::new(&initial, &restored, initial.position, 0).is_err());
        restored.node_type = 5;
        restored.rotation = f32::NAN;
        assert!(ScriptPathRestoration::new(&initial, &restored, initial.position, 0).is_err());
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_RESTORE_LAYER_ORACLE from local original type40 restore"]
    fn restoration_layer_matches_original_shaped_grids() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_RESTORE_LAYER_ORACLE").unwrap())
                .unwrap(),
        )
        .unwrap();
        let float = |v: &serde_json::Value| f32::from_bits(v.as_u64().unwrap() as u32);
        let position_bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
        for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let scene = ("fixture", "x");
            let (nodes, mut state) = native_initial_fixture(&case["initial"], scene);
            let slot = case["slot"].as_u64().unwrap() as usize;
            let mut current = nodes[slot].clone();
            current.w24 = current.w24 & 0xff00 | u16::from(current.script_flags());
            let coords: [(i32, i32); 2] = std::array::from_fn(|layer| {
                (
                    case["coords"][layer][0].as_i64().unwrap() as i32,
                    case["coords"][layer][1].as_i64().unwrap() as i32,
                )
            });
            current.ladder_nav_coord1 = coords[0];
            current.ladder_nav_coord2 = coords[1];
            let bytes: Vec<u8> = case["source"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as u8)
                .collect();
            let restored = crate::openpal3::loaders::scn_loader::read_script_node_fixture(&bytes);
            let destination = restored.nav_layer as u8 as usize;
            let (x, z) = coords[destination];
            let owner = case["sample_owner"].as_u64().unwrap() as u8;
            state.grids[destination].write_rectangle(&mut [x, z, x, z], owner);
            let model = state.objects[slot]
                .as_ref()
                .unwrap()
                .model_box
                .clone()
                .unwrap();
            let model_kind = state.objects[slot].as_ref().unwrap().model_kind;
            let mut samples = 0;
            let plan = ScriptPathLayerRestoration::new(
                &current,
                &restored,
                ScriptPathRestorePose {
                    position: current.position,
                    yaw: current.rotation,
                },
                model.size.y,
                |layer, coord| {
                    samples += 1;
                    assert_eq!((layer, coord), (destination, coords[destination]));
                    let height = if owner == 5 {
                        nodes[5].position.y
                    } else {
                        float(&case["raw_height"])
                    };
                    assert_eq!(case["sampled_height"], height.to_bits());
                    assert_eq!(case["box_height"], model.size.y.to_bits());
                    Ok(height)
                },
            )
            .unwrap();
            let frames = case["footprints"].as_array().unwrap();
            if let Some(transfer) = &plan.transfer {
                assert_eq!(samples, 1);
                assert_eq!(frames.len(), 2);
                assert_eq!(case["source_layer"], transfer.source_layer);
                assert_eq!(case["target_layer"], transfer.destination_layer);
                for (step, (layer, pose, value)) in [
                    (transfer.source_layer, transfer.erase, 255),
                    (transfer.destination_layer, transfer.publish, slot as u8),
                ]
                .into_iter()
                .enumerate()
                {
                    let expected = &frames[step];
                    assert_eq!(expected["before_copy"], true);
                    assert_eq!(expected["layer"], layer);
                    assert_eq!(
                        expected["position"],
                        serde_json::json!(position_bits(pose.position))
                    );
                    assert_eq!(expected["yaw"], pose.yaw.to_bits());
                    assert_eq!(expected["pitch"], current.pitch().to_bits());
                    assert_eq!(
                        expected["flags"],
                        serde_json::json!([current.w24 as u8, (current.w24 >> 8) as u8])
                    );
                    let origin = &case["initial"]["layers"][layer]["origin"];
                    let mut footprint = model
                        .at_pose(&current, pose.position, pose.yaw, 0.)
                        .unwrap()
                        .footprint(
                            &current,
                            model_kind,
                            (
                                origin[0].as_f64().unwrap() as f32,
                                origin[1].as_f64().unwrap() as f32,
                            ),
                            12.,
                            scene,
                        )
                        .unwrap()
                        .unwrap();
                    footprint.publish(&mut state.grids[layer], value).unwrap();
                    assert_eq!(expected["bounds"], serde_json::json!(footprint.bounds));
                    state.objects[slot].as_mut().unwrap().footprint = Some(footprint);
                    for layer in 0..2 {
                        for z in 0..8 {
                            for x in 0..8 {
                                assert_eq!(
                                    expected["grids"][layer][(z * 8 + x) as usize],
                                    state.grids[layer].object_at((x, z)).unwrap_or(255),
                                    "case {case_index}, step {step}, layer {layer}, ({x},{z})"
                                );
                            }
                        }
                    }
                }
            } else {
                assert_eq!(samples, 0);
                assert!(frames.is_empty());
            }
            state.objects[slot].as_mut().unwrap().predicate = plan.object;
            assert_eq!(
                case["position"],
                serde_json::json!(position_bits(plan.final_position))
            );
            assert_eq!(case["yaw"], restored.rotation.to_bits());
            assert_eq!(
                case["bounds"],
                serde_json::json!(
                    state.objects[slot]
                        .as_ref()
                        .unwrap()
                        .footprint
                        .as_ref()
                        .unwrap()
                        .bounds
                )
            );
            for layer in 0..2 {
                for z in 0..8 {
                    for x in 0..8 {
                        let index = (z * 8 + x) as usize;
                        assert_eq!(
                            case["grids"][layer][index],
                            state.grids[layer].object_at((x, z)).unwrap_or(255)
                        );
                        assert_eq!(
                            case["walkable"][layer][index],
                            state.cell(layer, x, z).unwrap().walkable,
                            "case {case_index}, layer {layer}, ({x},{z}) passability"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn restoration_layer_uses_pre_copy_coords_pose_and_separate_final_position() {
        let mut current = crate::openpal3::scene::mechanism_tests::node(91, 40, u16::MAX);
        current.nav_layer = 0x7f00;
        current.ladder_nav_coord2 = (5, 4);
        let mut restored = current.clone();
        restored.nav_layer = 0x2301;
        restored.ladder_nav_coord2 = (1, 2);
        restored.position = Vec3::new(60., 17., -12.);
        restored.rotation = -31.;
        restored.active = 0;
        restored.w24 = 0xa5;
        restored.dw184 = vec![0; 6];
        let pose = ScriptPathRestorePose {
            position: Vec3::new(12., 10., 24.),
            yaw: 37.,
        };
        let mut samples = 0;
        let plan =
            ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |layer, coord| {
                samples += 1;
                assert_eq!((layer, coord), (1, (5, 4)));
                Ok(100.125)
            })
            .unwrap();
        assert_eq!(samples, 1);
        let transfer = plan.transfer.unwrap();
        assert_eq!(transfer.publish.position.x, 12.);
        assert_eq!(transfer.publish.position.y, 130.125);
        assert_eq!(transfer.publish.position.z, 24.);
        assert_eq!(transfer.publish.yaw, 37.);
        assert_eq!(plan.final_position.y, 130.125);
        assert!(!plan.object.active);
        assert!(!plan.object.pass_state);
        restored.dw184[5] = 1;
        let plan =
            ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| Ok(100.125))
                .unwrap();
        assert_eq!(plan.transfer.unwrap().publish.position.y, 130.125);
        assert_eq!(plan.final_position.y, 17.);
    }

    #[test]
    fn restoration_layer_skips_unchanged_layers_and_rejects_invalid_inputs() {
        let current = crate::openpal3::scene::mechanism_tests::node(91, 40, u16::MAX);
        let mut restored = current.clone();
        restored.dw184 = vec![0; 6];
        restored.nav_layer = (current.nav_layer & 255) | 0x2300;
        restored.position.x = 60.;
        let pose = ScriptPathRestorePose {
            position: current.position,
            yaw: current.rotation,
        };
        let plan = ScriptPathLayerRestoration::new(&current, &restored, pose, f32::NAN, |_, _| {
            panic!("unchanged layer must not sample height")
        })
        .unwrap();
        assert!(plan.transfer.is_none());
        assert_eq!(plan.final_position.x, current.position.x);
        restored.nav_layer = 2;
        assert!(
            ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| Ok(0.)).is_err()
        );
        restored.nav_layer = current.nav_layer ^ 1;
        assert!(
            ScriptPathLayerRestoration::new(&current, &restored, pose, f32::NAN, |_, _| Ok(0.))
                .is_err()
        );
        assert!(
            ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| Ok(
                f32::INFINITY
            ))
            .is_err()
        );
        assert!(
            ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| bail!(
                "height owner unbound"
            ))
            .is_err()
        );
        restored.dw184[5] = 1;
        restored.position.x = f32::NAN;
        assert!(
            ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| Ok(0.)).is_err()
        );
        restored.node_type = 37;
        assert!(
            ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| Ok(0.)).is_err()
        );
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_RESTORE_SWITCH_ORACLE and PAL3_SCRIPT_OBJECT_SWITCH_LINKS_ORACLE"]
    fn restoration_switch_matches_original_grids_and_saved_link_order() {
        use super::super::{ScriptSwitchNavigation, ScriptSwitchObject};
        let position_bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
        for variable in [
            "PAL3_SCRIPT_OBJECT_RESTORE_SWITCH_ORACLE",
            "PAL3_SCRIPT_OBJECT_SWITCH_LINKS_ORACLE",
        ] {
            let native: serde_json::Value =
                serde_json::from_slice(&std::fs::read(std::env::var(variable).unwrap()).unwrap())
                    .unwrap();
            for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
                let scene = ("fixture", "x");
                let (mut nodes, mut state) = native_initial_fixture(&case["initial"], scene);
                for node in &mut nodes {
                    node.w24 = node.w24 & 0xff00 | u16::from(node.script_flags());
                }
                let bytes: Vec<u8> = case["source"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap() as u8)
                    .collect();
                let restored =
                    crate::openpal3::loaders::scn_loader::read_script_node_fixture(&bytes);
                let standalone = case["action"] == "sync";
                let work = if standalone {
                    case["work"].as_u64().unwrap() as u8
                } else {
                    case["state"][0x1c].as_u64().unwrap() as u8
                };
                let parent = ScriptSwitchObject {
                    node: if standalone { &restored } else { &nodes[22] },
                    source_ordinal: 22,
                    parent_layer: nodes[22].nav_layer as u8 as usize,
                    pose: ScriptPathRestorePose {
                        position: nodes[22].position,
                        yaw: restored.rotation,
                    },
                };
                let linked = nodes
                    .iter()
                    .enumerate()
                    .find(|(_, n)| n.index == restored.ladder_nav_coord2.0 as u16)
                    .map(|(slot, node)| ScriptSwitchObject {
                        node,
                        source_ordinal: slot as u8,
                        parent_layer: node.nav_layer as u8 as usize,
                        pose: ScriptPathRestorePose {
                            position: node.position,
                            yaw: node.rotation,
                        },
                    });
                let rider = case.get("rider").is_some_and(|v| !v.is_null());
                let mut queries = 0;
                let plan = ScriptSwitchNavigation::new(
                    parent,
                    (!standalone).then_some(&restored),
                    work,
                    linked,
                    rider,
                    |name, id| {
                        queries += 1;
                        let catalog = &case["catalog"];
                        if catalog["map"]
                            .as_str()
                            .unwrap()
                            .eq_ignore_ascii_case("fixture")
                            && catalog["scene"]
                                .as_str()
                                .unwrap()
                                .as_bytes()
                                .eq_ignore_ascii_case(name)
                        {
                            return Ok(catalog["records"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .find(|r| r["id"] == id)
                                .is_some_and(|r| r["switched"] != 0));
                        }
                        Ok(false)
                    },
                );
                if rider {
                    assert!(plan.is_err());
                    assert_eq!(queries, 0);
                    continue;
                }
                let plan = plan.unwrap();
                assert_eq!(queries, case["lookups"].as_array().map_or(0, |v| v.len()));
                let frames = case["footprints"].as_array().unwrap();
                assert_eq!(plan.rasters.len(), frames.len());
                state.objects[22].as_mut().unwrap().predicate = plan.object;
                for (step, raster) in plan.rasters.iter().enumerate() {
                    let expected = &frames[step];
                    let slot = raster.source_ordinal as usize;
                    let node = if slot == 22 { &restored } else { &nodes[slot] };
                    assert_eq!(expected["slot"], slot);
                    assert_eq!(expected["source_layer"], raster.coordinate_layer);
                    assert_eq!(expected["layer"], raster.grid_layer);
                    assert_eq!(expected["remove"], u8::from(raster.remove));
                    assert_eq!(
                        expected["position"],
                        serde_json::json!(position_bits(raster.pose.position))
                    );
                    assert_eq!(expected["yaw"], raster.pose.yaw.to_bits());
                    assert_eq!(expected["pitch"], node.pitch().to_bits());
                    let origin = &case["initial"]["layers"][raster.coordinate_layer]["origin"];
                    let object = state.objects[slot].as_mut().unwrap();
                    let mut footprint = object
                        .model_box
                        .as_ref()
                        .unwrap()
                        .at_pose(node, raster.pose.position, raster.pose.yaw, 0.)
                        .unwrap()
                        .footprint(
                            node,
                            object.model_kind,
                            (
                                origin[0].as_f64().unwrap() as f32,
                                origin[1].as_f64().unwrap() as f32,
                            ),
                            12.,
                            scene,
                        )
                        .unwrap()
                        .unwrap();
                    footprint
                        .publish(
                            &mut state.grids[raster.grid_layer],
                            if raster.remove {
                                255
                            } else {
                                raster.source_ordinal
                            },
                        )
                        .unwrap();
                    assert_eq!(expected["bounds"], serde_json::json!(footprint.bounds));
                    object.footprint = Some(footprint);
                    for layer in 0..2 {
                        for z in 0..8 {
                            for x in 0..8 {
                                assert_eq!(
                                    expected["grids"][layer][(z * 8 + x) as usize],
                                    state.grids[layer].object_at((x, z)).unwrap_or(255),
                                    "{variable}, case {case_index}, step {step}, layer {layer}, ({x},{z})"
                                );
                            }
                        }
                    }
                }
                assert_eq!(
                    case["final"]["22"]["position"],
                    serde_json::json!(position_bits(plan.position))
                );
                assert_eq!(case["final"]["22"]["layer"], plan.layer);
                assert_eq!(case["final"]["22"]["parent_layer"], plan.parent_layer);
                assert_eq!(case["final"]["22"]["work"], plan.work_state);
                if let Some(child) = plan.linked {
                    assert_eq!(
                        case["final"]["7"]["position"],
                        serde_json::json!(position_bits(child.pose.position))
                    );
                    assert_eq!(case["final"]["7"]["layer"], child.layer);
                    assert_eq!(case["final"]["7"]["parent_layer"], child.parent_layer);
                }
                for slot in [22, 7] {
                    let object = state.objects[slot].as_ref().unwrap();
                    assert_eq!(
                        case["final"][slot.to_string()]["flags"][1]
                            .as_u64()
                            .unwrap()
                            != 0,
                        object.predicate.pass_state
                    );
                    assert_eq!(
                        case["final"][slot.to_string()]["bounds"],
                        serde_json::json!(object.footprint.as_ref().unwrap().bounds)
                    );
                }
                for layer in 0..2 {
                    for z in 0..8 {
                        for x in 0..8 {
                            let index = (z * 8 + x) as usize;
                            assert_eq!(
                                case["grids"][layer][index],
                                state.grids[layer].object_at((x, z)).unwrap_or(255)
                            );
                            assert_eq!(
                                case["walkable"][layer][index],
                                state.cell(layer, x, z).unwrap().walkable
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn initial_navigation_rejects_unverified_models_and_slots() {
        let mut node = crate::openpal3::scene::mechanism_tests::node(91, 7, u16::MAX);
        node.name = "fixture.cvd".into();
        let layers = || {
            vec![ScriptInitialLayer {
                width: 1,
                height: 1,
                origin: (0., 0.),
                clearances: vec![3],
            }]
        };
        assert!(
            ScriptInitialNavigation::new(&[node.clone()], &[None], layers(), ("x", "y")).is_err()
        );
        node.active = 0;
        for kind in [0, 2, 3, 4] {
            assert!(
                ScriptInitialNavigation::new(
                    &[node.clone()],
                    &[Some(ScriptLoadedModel { kind, bounds: None })],
                    layers(),
                    ("x", "y")
                )
                .is_err()
            );
        }
        let models = [Some(ScriptLoadedModel {
            kind: 4,
            bounds: None,
        })];
        node.name = "+4".into();
        assert!(
            ScriptInitialNavigation::new(&[node.clone()], &models, layers(), ("x", "y")).is_ok()
        );
        node.name = "G01.CVD".into();
        assert!(
            ScriptInitialNavigation::new(&[node.clone()], &models, layers(), ("x", "y")).is_ok()
        );
        node.node_type = 24;
        node.ladder_nav_coord1.1 = 1;
        assert!(
            ScriptInitialNavigation::new(&[node.clone()], &models, layers(), ("x", "y")).is_err()
        );
        node.ladder_nav_coord1.1 = 0;
        node.node_type = 37;
        assert!(
            ScriptInitialNavigation::new(&[node.clone()], &models, layers(), ("x", "y")).is_err()
        );
        node.name = "+3".into();
        assert!(
            ScriptInitialNavigation::new(&[node.clone()], &models, layers(), ("x", "y")).is_ok()
        );
        assert!(
            ScriptInitialNavigation::new(
                &vec![node; 256],
                &vec![models[0].clone(); 256],
                layers(),
                ("x", "y")
            )
            .is_err()
        );
    }

    #[test]
    fn initial_registration_keeps_double_publication_and_zero_trigger_rectangles() {
        let mut node = crate::openpal3::scene::mechanism_tests::node(91, 5, u16::MAX);
        node.active = 0;
        node.w24 = 1;
        let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
        assert!(!plan.object.active);
        assert!(plan.model_footprint);
        assert_eq!(plan.trigger_rectangle, Some([0; 4]));
        node.node_type = 25;
        node.ladder_nav_coord1.0 = 2;
        let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
        assert!(!plan.model_footprint);
        assert!(plan.trigger_rectangle.is_none());
        node.node_type = 0;
        let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
        assert!(!plan.model_footprint);
        assert_eq!(plan.trigger_rectangle, Some([0; 4]));
        node.node_type = 37;
        assert!(ScriptPathRegistration::initial_for_node(&node).is_err());
        node.name = "+3".into();
        let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
        assert!(!plan.model_footprint);
        assert!(plan.trigger_rectangle.is_none());
    }

    #[test]
    fn initial_registration_uses_loader_flags_instead_of_authored_low_byte() {
        let mut node = crate::openpal3::scene::mechanism_tests::node(91, 5, u16::MAX);
        node.w24 = 0xff00;
        let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
        assert!(plan.model_footprint);
        assert_eq!(plan.trigger_rectangle, Some([0; 4]));
        node.node_type = 0xab07;
        node.w24 |= 0xff;
        let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
        assert!(plan.model_footprint);
        assert!(plan.trigger_rectangle.is_none());
        node.node_type = 0;
        node.w24 &= 0xff00;
        let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
        assert!(!plan.model_footprint);
        assert!(plan.object.pass_state);
        assert_eq!(plan.trigger_rectangle, Some([0; 4]));
        node.node_type = 10;
        node.w24 |= 0xff;
        let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
        assert!(!plan.model_footprint);
        assert!(plan.object.pass_state);
        assert!(plan.trigger_rectangle.is_none());
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_REGISTRATION_ORACLE from local original layer registration"]
    fn initial_registration_sequence_matches_original_layers_and_writes() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_REGISTRATION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let rectangle =
            |value: &serde_json::Value| std::array::from_fn(|i| value[i].as_i64().unwrap() as i32);
        for case in native["cases"].as_array().unwrap() {
            let nodes = case["nodes"].as_array().unwrap();
            let mut plans: Vec<_> = nodes
                .iter()
                .map(|input| {
                    let mut node = crate::openpal3::scene::mechanism_tests::node(
                        input["id"].as_u64().unwrap() as u16,
                        input["kind"].as_u64().unwrap() as u16,
                        u16::MAX,
                    );
                    node.name = input["name"].as_str().unwrap().into();
                    node.active = input["active"].as_u64().unwrap() as u8;
                    node.switch_state = input["switched"].as_u64().unwrap() as u8;
                    node.w24 = input["flags"].as_u64().unwrap() as u16;
                    node.ladder_nav_coord1.0 = input["substate"].as_u64().unwrap() as i32;
                    node.ladder_nav_coord2.1 = input["parameter"].as_u64().unwrap() as i32;
                    let [x1, z1, x2, z2] = rectangle(&input["authored"]);
                    node.nav_trigger_coord_min = (x1, z1);
                    node.nav_trigger_coord_max = (x2, z2);
                    if case["source_records"] == true {
                        ScriptPathRegistration::initial_for_node(&node).unwrap()
                    } else {
                        ScriptPathRegistration::initial_with_flags(&node, node.w24 as u8).unwrap()
                    }
                })
                .collect();
            let mut initialized = vec![];
            let mut models = vec![];
            let mut writes = vec![];
            for layer in 0..2 {
                let mut grid = ScriptPathOccupancy::new(8, 8).unwrap();
                for (slot, plan) in plans.iter_mut().enumerate() {
                    if nodes[slot]["layer"] != layer {
                        continue;
                    }
                    initialized.push(slot);
                    let mut publish = |bounds: &mut [i32; 4], source: &str| {
                        writes.push(serde_json::json!({
                            "layer": layer, "slot": slot, "bounds": bounds, "source": source,
                        }));
                        grid.write_rectangle(bounds, slot as u8);
                    };
                    if plan.model_footprint {
                        models.push(slot);
                        publish(&mut rectangle(&nodes[slot]["model"]), "model");
                    }
                    if let Some(bounds) = &mut plan.trigger_rectangle {
                        publish(bounds, "authored");
                    }
                }
                for z in 0..8 {
                    for x in 0..8 {
                        assert_eq!(
                            grid.object_at((x, z)).unwrap_or(u8::MAX),
                            case["grids"][layer][(z * 8 + x) as usize].as_u64().unwrap() as u8
                        );
                    }
                }
            }
            assert_eq!(serde_json::json!(initialized), case["initialized"]);
            assert_eq!(serde_json::json!(models), case["models"]);
            assert_eq!(serde_json::json!(writes), case["writes"]);
            for (slot, plan) in plans.iter().enumerate() {
                assert_eq!(case["final"][slot]["slot"], slot);
                assert_eq!(case["final"][slot]["pass_state"], plan.object.pass_state);
                assert_eq!(
                    serde_json::json!(
                        plan.trigger_rectangle
                            .unwrap_or_else(|| rectangle(&nodes[slot]["authored"]))
                    ),
                    case["final"][slot]["authored"]
                );
            }
        }
    }

    #[test]
    fn script_path_returns_a_partial_route_instead_of_failing_at_a_wall() {
        let cell = |(x, z)| {
            ((0..5).contains(&x) && (0..5).contains(&z)).then_some(ScriptPathCell {
                walkable: x != 2,
                clearance: 3,
            })
        };
        let path = find_script_path((0, 0), (4, 4), cell).unwrap().unwrap();
        assert_eq!(path.first(), Some(&(0, 0)));
        assert_eq!(path.last(), Some(&(1, 4)));
        assert!(path.iter().all(|&(x, _)| x < 2));
        assert!(find_script_path((0, 0), (0, 0), cell).unwrap().is_none());
        assert!(find_script_path((2, 0), (4, 4), cell).unwrap().is_none());
    }

    #[test]
    fn script_path_can_cross_a_diagonal_without_clear_orthogonal_neighbors() {
        let path = find_script_path((0, 0), (1, 1), |p| {
            [(0, 0), (1, 1)].contains(&p).then_some(ScriptPathCell {
                walkable: true,
                clearance: 2,
            })
        })
        .unwrap()
        .unwrap();
        assert_eq!(path, [(0, 0), (1, 1)]);
    }

    #[test]
    fn script_path_matches_mixed_clearance_native_routes() {
        for (grid, expected) in [
            (
                [[3, 0, 0, 2], [2, 7, 7, 2], [2, 4, 2, 4], [0, 4, 7, 3]],
                [(0, 0), (1, 1), (2, 1), (3, 2), (3, 3)],
            ),
            (
                [[3, 3, 7, 7], [4, 0, 4, 4], [2, 3, 3, 2], [7, 7, 2, 3]],
                [(0, 0), (0, 1), (1, 2), (2, 2), (3, 3)],
            ),
            (
                [[3, 0, 2, 0], [2, 2, 3, 0], [3, 4, 0, 3], [4, 7, 2, 3]],
                [(0, 0), (0, 1), (1, 2), (2, 3), (3, 3)],
            ),
        ] {
            let path = find_script_path((0, 0), (3, 3), |(x, z)| {
                ((0..4).contains(&x) && (0..4).contains(&z)).then(|| {
                    let clearance = grid[z as usize][x as usize];
                    ScriptPathCell {
                        walkable: clearance > 1,
                        clearance,
                    }
                })
            })
            .unwrap()
            .unwrap();
            assert_eq!(path, expected, "{grid:?}");
        }
    }

    #[test]
    fn script_path_caps_the_emitted_prefix_of_a_budget_limited_route() {
        let path = find_script_path((0, 0), (511, 0), |(x, z)| {
            ((0..512).contains(&x) && z == 0).then_some(ScriptPathCell {
                walkable: true,
                clearance: 3,
            })
        })
        .unwrap()
        .unwrap();
        assert_eq!(path, (0..256).map(|x| (x, 0)).collect::<Vec<_>>());
    }

    #[test]
    fn script_path_rejects_unverified_clearance_instead_of_substituting_a_cost() {
        assert!(
            find_script_path((0, 0), (1, 0), |_| Some(ScriptPathCell {
                walkable: true,
                clearance: 8,
            }))
            .is_err()
        );
    }

    #[test]
    fn occupancy_circle_includes_its_boundary_and_erases_without_restoring_owners() {
        let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
        occupancy.write_rectangle(&mut [0, 0, 7, 7], 17);
        occupancy.write_circle((3, 3), 2, 23);
        assert_eq!(occupancy.object_at((1, 3)), Some(23));
        assert_eq!(occupancy.object_at((5, 3)), Some(23));
        assert_eq!(occupancy.object_at((5, 5)), Some(17));
        occupancy.write_circle((3, 3), 2, u8::MAX);
        assert_eq!(occupancy.object_at((3, 3)), None);
        assert_eq!(occupancy.object_at((5, 5)), Some(17));
        occupancy.write_circle((5, 5), -1, 99);
        assert_eq!(occupancy.object_at((5, 5)), Some(17));
        occupancy.write_circle((5, 5), 0, 99);
        assert_eq!(occupancy.object_at((5, 5)), Some(99));
    }

    #[test]
    fn occupancy_polygon_preserves_extended_projection_and_narrow_edge_coverage() {
        let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
        occupancy
            .write_polygon([(0, 5), (7, 5), (1, 6), (-6, 6)], 17)
            .unwrap();
        assert_eq!(occupancy.object_at((4, 2)), None);
        assert_eq!(occupancy.object_at((4, 7)), Some(17));
        let mut narrow = ScriptPathOccupancy::new(8, 8).unwrap();
        narrow
            .write_polygon([(2, 1), (3, 1), (3, 6), (2, 6)], 23)
            .unwrap();
        assert_eq!(narrow.object_at((2, 1)), Some(23));
        assert_eq!(narrow.object_at((3, 1)), Some(23));
        assert_eq!(narrow.object_at((3, 6)), None);
        assert!(narrow.write_polygon([(60001, 0); 4], 17).is_err());
        assert_eq!(narrow.object_at((3, 1)), Some(23));
    }

    #[test]
    fn occupancy_rectangles_are_inclusive_clipped_and_erase_overlapping_owners() {
        let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
        let mut first = [-2, -3, 5, 5];
        occupancy.write_rectangle(&mut first, 17);
        assert_eq!(first, [0, 0, 5, 5]);
        assert_eq!(occupancy.object_at((0, 0)), Some(17));
        assert_eq!(occupancy.object_at((5, 5)), Some(17));
        occupancy.write_rectangle(&mut [3, 3, 6, 6], 23);
        occupancy.write_rectangle(&mut first, u8::MAX);
        assert_eq!(occupancy.object_at((4, 4)), None);
        assert_eq!(occupancy.object_at((6, 6)), Some(23));
        assert_eq!(occupancy.object_at((8, 0)), None);
        occupancy.write_rectangle(&mut [7, 7, 2, 2], 99);
        assert_eq!(occupancy.object_at((6, 6)), Some(23));
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_NAVIGATION_ORACLE from local original object navigation"]
    fn object_navigation_occupancy_matches_original() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_NAVIGATION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["initial"]
            .as_array()
            .unwrap()
            .iter()
            .chain(native["specials"].as_array().unwrap())
        {
            let mut node = crate::openpal3::scene::mechanism_tests::node(
                91,
                case["kind"].as_u64().unwrap() as u16,
                u16::MAX,
            );
            node.name = if case["special"] == true {
                "+3"
            } else {
                "fixture.cvd"
            }
            .into();
            node.w24 = (case["authored_pass"].as_u64().unwrap() as u16) << 8 | 1;
            node.switch_state = case["switched"].as_u64().unwrap() as u8;
            node.ladder_nav_coord1.0 = case["substate"].as_u64().unwrap() as i32;
            node.ladder_nav_coord2.1 = case["parameter"].as_u64().unwrap() as i32;
            let plan = ScriptPathRegistration::initial_with_flags(&node, node.w24 as u8).unwrap();
            assert_eq!(plan.object.pass_state, case["pass_state"] != 0, "{case}");
            assert_eq!(
                plan.model_footprint,
                !case["footprints"].as_array().unwrap().is_empty(),
                "{case}"
            );
            assert_eq!(
                plan.trigger_rectangle.is_some(),
                case["result"] == 0,
                "{case}"
            );
        }
        let check = |occupancy: &ScriptPathOccupancy, operation: &serde_json::Value| {
            for z in 0..8 {
                for x in 0..8 {
                    assert_eq!(
                        occupancy.object_at((x, z)).unwrap_or(u8::MAX),
                        operation["cells"][(z * 8 + x) as usize].as_u64().unwrap() as u8,
                        "cell ({x}, {z}) {operation}"
                    );
                }
            }
        };
        for case in native["rectangles"].as_array().unwrap() {
            let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
            for operation in case["operations"].as_array().unwrap() {
                let mut rectangle =
                    std::array::from_fn(|i| operation["rectangle"][i].as_i64().unwrap() as i32);
                occupancy
                    .write_rectangle(&mut rectangle, operation["slot"].as_u64().unwrap() as u8);
                for (i, coordinate) in rectangle.iter().enumerate() {
                    assert_eq!(
                        *coordinate,
                        operation["clamped"][i].as_i64().unwrap() as i32
                    );
                }
                check(&occupancy, operation);
            }
        }
        for case in native["polygons"].as_array().unwrap() {
            let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
            for operation in case["operations"].as_array().unwrap() {
                let vertices = std::array::from_fn(|i| {
                    (
                        operation["vertices"][i][0].as_i64().unwrap() as i32,
                        operation["vertices"][i][1].as_i64().unwrap() as i32,
                    )
                });
                occupancy
                    .write_polygon(vertices, operation["slot"].as_u64().unwrap() as u8)
                    .unwrap();
                check(&occupancy, operation);
                if operation["slot"] != u8::MAX {
                    for z in 0..8 {
                        for x in 0..8 {
                            assert_eq!(
                                script_polygon_contains(vertices, (x, z)).unwrap(),
                                occupancy.object_at((x, z)).is_some(),
                                "containment ({x}, {z}) {operation}"
                            );
                        }
                    }
                }
            }
        }
        for case in native["circles"].as_array().unwrap() {
            let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
            for operation in case["operations"].as_array().unwrap() {
                occupancy.write_circle(
                    (
                        operation["center"][0].as_i64().unwrap() as i32,
                        operation["center"][1].as_i64().unwrap() as i32,
                    ),
                    operation["radius"].as_i64().unwrap() as i32,
                    operation["slot"].as_u64().unwrap() as u8,
                );
                check(&occupancy, operation);
            }
        }
    }

    #[test]
    fn path_object_overrides_preserve_raw_cost_and_distinguish_activity_and_substate() {
        let mut object = ScriptPathObject {
            active: true,
            kind: 5,
            pass_state: true,
            substate: 0,
        };
        let cell = ScriptPathCell::from_object(0, Some(object));
        assert!(cell.walkable);
        assert_eq!(cell.clearance, 0);
        object.kind = 11;
        assert!(!ScriptPathCell::from_object(0, Some(object)).walkable);
        object.substate = 1;
        assert!(ScriptPathCell::from_object(0, Some(object)).walkable);
        object.kind = 0;
        object.pass_state = false;
        assert!(!ScriptPathCell::from_object(2, Some(object)).walkable);
        object.active = false;
        assert!(ScriptPathCell::from_object(2, Some(object)).walkable);
        assert!(!ScriptPathCell::from_object(0, None).walkable);
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_ROLE_PATH_SEARCH_ORACLE from local original path searches"]
    fn script_path_matches_original_search_routes() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_ROLE_PATH_SEARCH_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let object = |value: &serde_json::Value| {
            value.is_object().then(|| ScriptPathObject {
                active: value["active"].as_u64().unwrap() != 0,
                kind: value["kind"].as_u64().unwrap() as u8,
                pass_state: value["pass_state"].as_u64().unwrap() != 0,
                substate: value["substate"].as_u64().unwrap() as u32,
            })
        };
        if let Some(predicates) = native["predicate"].as_array() {
            for predicate in predicates {
                let cell = ScriptPathCell::from_object(
                    predicate["clearance"].as_u64().unwrap() as u8,
                    object(predicate),
                );
                for result in predicate["results"].as_array().unwrap() {
                    assert_eq!(cell.walkable, result.as_bool().unwrap(), "{predicate}");
                }
            }
        }
        for case in native["cases"].as_array().unwrap() {
            let coord = |value: &serde_json::Value| {
                (
                    value[0].as_i64().unwrap() as i32,
                    value[1].as_i64().unwrap() as i32,
                )
            };
            let width = case["width"].as_i64().unwrap() as i32;
            let height = case["height"].as_i64().unwrap() as i32;
            let blocked: Vec<_> = case["blocked"]
                .as_array()
                .unwrap()
                .iter()
                .map(coord)
                .collect();
            let clearance = case["clearance"].as_u64().unwrap() as u8;
            let result = find_script_path(coord(&case["start"]), coord(&case["end"]), |p| {
                (p.0 >= 0 && p.0 < width && p.1 >= 0 && p.1 < height).then(|| {
                    let clearance = if blocked.contains(&p) {
                        0
                    } else {
                        case["clearances"][p.1 as usize][p.0 as usize]
                            .as_u64()
                            .map_or(clearance, |value| value as u8)
                    };
                    let cell = if p == coord(&case["end"]) {
                        ScriptPathCell::from_object(clearance, object(&case["object"]))
                    } else {
                        ScriptPathCell::from_object(clearance, None)
                    };
                    if case["object"].is_object() && p == coord(&case["end"]) {
                        assert_eq!(cell.walkable, case["target_walkable"] == true, "{case}");
                    }
                    cell
                })
            })
            .unwrap();
            assert_eq!(result.is_some(), case["result"] == 1, "{case}");
            if let Some(result) = result {
                let cell = case["cell_size"].as_f64().unwrap();
                let expected: Vec<_> = case["points"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        (
                            (p[0].as_f64().unwrap() / cell - 0.5) as i32,
                            (p[2].as_f64().unwrap() / cell - 0.5) as i32,
                        )
                    })
                    .collect();
                assert_eq!(result, expected, "{case}");
            }
        }
    }
}
