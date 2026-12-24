use anyhow::{Context, Result, bail, ensure};
use radiance::math::Vec3;
use std::collections::HashMap;

use super::{ScriptObjectEvent, ScriptPathBox, ScriptPathFootprint, ScriptSwitchNavigation};
use crate::{GameType, openpal3::loaders::scn_loader::ScnNode};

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
        Self::initial_with_flags(node, node.script_flags(), None)
    }

    pub fn initial_for_node_with_global_switch(
        node: &ScnNode,
        global_switch_state: Option<bool>,
    ) -> Result<Self> {
        Self::initial_with_flags(node, node.script_flags(), global_switch_state)
    }

    fn initial_with_flags(
        node: &ScnNode,
        runtime_flags: u8,
        global_switch_state: Option<bool>,
    ) -> Result<Self> {
        let object =
            ScriptPathObject::initial_for_node_with_global_switch(node, global_switch_state)?;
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
            | 37..=38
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
        Self::initial_for_node_with_global_switch(node, None)
    }

    pub fn initial_for_node_with_global_switch(
        node: &ScnNode,
        global_switch_state: Option<bool>,
    ) -> Result<Self> {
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
                37 => global_switch_state.context(
                    "PAL3 type37 navigation initialization requires its model-state owner",
                )?,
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

#[derive(Clone, Copy, Debug)]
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

#[derive(Clone, Debug)]
pub struct ScriptInitialObject {
    pub predicate: ScriptPathObject,
    pub layer: usize,
    pub position: Vec3,
    pub yaw: f32,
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
    origins: Vec<(f32, f32)>,
    scene: (String, String),
    pal3a: bool,
    objects: Vec<Option<ScriptInitialObject>>,
}

impl ScriptInitialNavigation {
    #[cfg(test)]
    pub(super) fn new(
        nodes: &[ScnNode],
        models: &[Option<ScriptLoadedModel>],
        layers: Vec<ScriptInitialLayer>,
        scene: (&str, &str),
    ) -> Result<Self> {
        Self::new_with_global_switch(nodes, models, layers, scene, GameType::PAL3, None)
    }

    pub(super) fn new_with_global_switch(
        nodes: &[ScnNode],
        models: &[Option<ScriptLoadedModel>],
        layers: Vec<ScriptInitialLayer>,
        scene: (&str, &str),
        game: GameType,
        global_switch_state: Option<bool>,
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
        let mut origins = Vec::with_capacity(layers.len());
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
                let mut plan = ScriptPathRegistration::initial_for_node_with_global_switch(
                    node,
                    global_switch_state,
                )
                .with_context(|| format!("PAL3 initial object slot {slot}"))?;
                if game == GameType::PAL3A && plan.object.kind == 8 && plan.model_footprint {
                    // PAL3A initial kind-8 registration sets +0x451 after publishing the footprint.
                    plan.object.pass_state = true;
                }
                if game == GameType::PAL3A && plan.object.kind == 49 {
                    plan.model_footprint = true;
                    plan.trigger_rectangle = None;
                    plan.object.pass_state = node.pal3a_moving_floor_initial_pass();
                }
                if game == GameType::PAL3A && plan.object.kind == 51 {
                    plan.model_footprint = true;
                }
                if game == GameType::PAL3A
                    && plan.object.kind == 25
                    && plan.model_footprint
                    && model.kind == 4
                    && node.name.starts_with('+')
                    && node.name != "+4"
                {
                    // 42d33a publishes the authored rectangle instead of model bounds.
                    plan.model_footprint = false;
                    plan.trigger_rectangle = Some([
                        node.nav_trigger_coord_min.0,
                        node.nav_trigger_coord_min.1,
                        node.nav_trigger_coord_max.0,
                        node.nav_trigger_coord_max.1,
                    ]);
                }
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
                        matches!(model.kind, 2..=4),
                        "Unverified PAL3 model kind {} at slot {slot}",
                        model.kind
                    );
                    let local = model.bounds.as_ref().with_context(|| {
                        format!("Missing native PAL3 model cache at slot {slot}")
                    })?;
                    // Native D8BEC4 starts at 12, independently of the legacy NAV block sizes.
                    footprint = local
                        .at_pose(node, node.position, node.rotation, 0.)?
                        .footprint_for_game(node, model.kind, input.origin, 12., scene, game)?;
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
                    layer,
                    position: node.position,
                    yaw: node.rotation,
                    model_kind: model.kind,
                    model_box: model.bounds.clone(),
                    footprint,
                    trigger_rectangle,
                });
            }
            grids.push(grid);
            clearances.push(input.clearances);
            origins.push(input.origin);
        }
        Ok(Self {
            grids,
            clearances,
            origins,
            scene: (scene.0.to_string(), scene.1.to_string()),
            pal3a: game == GameType::PAL3A,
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

    pub fn to_mutable(&self) -> ScriptMutableNavigation {
        ScriptMutableNavigation {
            grids: self.grids.clone(),
            clearances: self.clearances.clone(),
            origins: self.origins.clone(),
            scene: self.scene.clone(),
            pal3a: self.pal3a,
            objects: self
                .objects
                .iter()
                .map(|slot| {
                    slot.as_ref().map(|obj| ScriptMutableObject {
                        predicate: obj.predicate,
                        layer: obj.layer,
                        position: obj.position,
                        moving_floor_phase: (obj.predicate.kind == 49 && obj.footprint.is_some())
                            .then_some(0),
                        yaw: obj.yaw,
                        model_kind: obj.model_kind,
                        model_box: obj.model_box.clone(),
                        footprint: obj.footprint.clone(),
                        trigger_rectangle: obj.trigger_rectangle,
                    })
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ScriptMutableObject {
    pub predicate: ScriptPathObject,
    pub layer: usize,
    pub position: Vec3,
    moving_floor_phase: Option<u32>,
    pub yaw: f32,
    pub model_kind: u32,
    pub model_box: Option<ScriptPathBox>,
    pub footprint: Option<ScriptPathFootprint>,
    pub trigger_rectangle: Option<[i32; 4]>,
}

#[derive(Clone, Copy, Debug)]
pub struct ScriptSavedRecord<'a> {
    pub node: &'a ScnNode,
    pub work_state: u8,
}

/// Mutable source-ordinal navigation owner with atomic restoration transactions.
#[derive(Clone, Debug)]
pub struct ScriptMutableNavigation {
    grids: Vec<ScriptPathOccupancy>,
    clearances: Vec<Vec<u8>>,
    origins: Vec<(f32, f32)>,
    scene: (String, String),
    pal3a: bool,
    objects: Vec<Option<ScriptMutableObject>>,
}

impl ScriptMutableNavigation {
    fn game(&self) -> GameType {
        if self.pal3a {
            GameType::PAL3A
        } else {
            GameType::PAL3
        }
    }

    pub(super) fn set_object_position(&mut self, slot: usize, position: Vec3) {
        if let Some(Some(object)) = self.objects.get_mut(slot) {
            object.position = position;
        }
    }

    pub(super) fn update_moving_floor(
        &mut self,
        slot: usize,
        phase: u32,
        height: f32,
        passable: bool,
    ) {
        if let Some(Some(object)) = self.objects.get_mut(slot)
            && object.moving_floor_phase.is_some()
        {
            object.moving_floor_phase = Some(phase);
            object.position.y = height;
            object.predicate.pass_state = passable;
        }
    }

    pub(super) fn moving_floor_height(
        &self,
        layer: usize,
        cell: Coord,
        raw_height: f32,
    ) -> Option<f32> {
        let slot = self.grid(layer)?.object_at(cell)?;
        let object = self.object(usize::from(slot))?;
        let phase = object.moving_floor_phase?;
        if !object.predicate.pass_state {
            Some(0.)
        } else if phase % 2 == 1 {
            Some(object.position.y)
        } else {
            Some(if self.cell(layer, cell.0, cell.1)?.clearance >= 2 {
                raw_height
            } else {
                0.
            })
        }
    }

    pub fn object(&self, source_ordinal: usize) -> Option<&ScriptMutableObject> {
        self.objects.get(source_ordinal)?.as_ref()
    }

    pub fn grid(&self, layer: usize) -> Option<&ScriptPathOccupancy> {
        self.grids.get(layer)
    }

    #[cfg(test)]
    pub(super) fn grid_mut(&mut self, layer: usize) -> Option<&mut ScriptPathOccupancy> {
        self.grids.get_mut(layer)
    }

    pub fn origin(&self, layer: usize) -> Option<(f32, f32)> {
        self.origins.get(layer).copied()
    }

    pub fn sync_layer_clearances(&mut self, layer: usize, clearances: &[u8]) {
        if let Some(target) = self.clearances.get_mut(layer)
            && target.len() == clearances.len()
        {
            target.copy_from_slice(clearances);
        }
    }

    #[cfg(test)]
    pub(super) fn object_mut(&mut self, source_ordinal: usize) -> Option<&mut ScriptMutableObject> {
        self.objects.get_mut(source_ordinal)?.as_mut()
    }

    pub fn cell(&self, layer: usize, x: i32, z: i32) -> Option<ScriptPathCell> {
        let (clearance, object) = self.path_cell_inputs(layer, (x, z))?;
        Some(ScriptPathCell::from_object(
            clearance,
            object.map(|object| object.predicate),
        ))
    }

    fn path_cell_inputs(
        &self,
        layer: usize,
        (x, z): Coord,
    ) -> Option<(u8, Option<&ScriptMutableObject>)> {
        let grid = self.grids.get(layer)?;
        if x < 0 || z < 0 || x as usize >= grid.width || z as usize >= grid.height {
            return None;
        }
        let clearance = self.clearances[layer][z as usize * grid.width + x as usize];
        let object = grid
            .object_at((x, z))
            .and_then(|slot| self.object(usize::from(slot)));
        Some((clearance, object))
    }

    /// Native 4215b0 grid visibility against live mutable occupancy and raw terrain.
    pub fn line_visible(&self, layer: usize, start: Coord, end: Coord) -> bool {
        script_line_visible(start, end, |coord| self.cell(layer, coord.0, coord.1))
    }

    /// Native 421a90/421150 exempts the target's footprint, not its raw terrain.
    pub fn interaction_line_visible(
        &self,
        layer: usize,
        start: Coord,
        end: Coord,
        target: usize,
    ) -> bool {
        script_line_visible(start, end, |coord| {
            self.interaction_cell(layer, coord, target)
        })
    }

    pub fn interaction_path(
        &self,
        layer: usize,
        start: Coord,
        end: Coord,
        target: usize,
    ) -> Result<Option<Vec<Coord>>> {
        find_script_path(start, end, |coord| {
            self.interaction_cell(layer, coord, target)
        })
    }

    fn interaction_cell(
        &self,
        layer: usize,
        (x, z): Coord,
        target: usize,
    ) -> Option<ScriptPathCell> {
        let grid = self.grids.get(layer)?;
        let cell = self.cell(layer, x, z)?;
        let terrain = cell.clearance > 1;
        let walkable = grid
            .object_at((x, z))
            .filter(|&slot| usize::from(slot) != target)
            .and_then(|slot| self.objects[usize::from(slot)].as_ref())
            .map_or(terrain, |object| {
                if matches!(object.predicate.kind, 5 | 22) {
                    terrain || object.predicate.pass_state
                } else {
                    terrain && object.predicate.pass_state
                }
            });
        Some(ScriptPathCell { walkable, ..cell })
    }

    /// Grid search against live mutable occupancy and raw terrain.
    pub fn find_path(&self, layer: usize, start: Coord, end: Coord) -> Result<Option<Vec<Coord>>> {
        find_script_path(start, end, |coord| self.cell(layer, coord.0, coord.1))
    }

    pub(super) fn actor_path_cell(
        &self,
        layer: usize,
        coord: Coord,
        min_clearance: u8,
        actor_height: f32,
    ) -> Option<ScriptPathCell> {
        let (clearance, object) = self.path_cell_inputs(layer, coord)?;
        let predicate = object.map(|object| object.predicate);
        if !self.pal3a {
            return Some(ScriptPathCell::from_object(clearance, predicate));
        }
        let terrain = clearance >= min_clearance;
        let walkable = if let Some(blocker) =
            object.filter(|object| object.predicate.active && object.predicate.kind == 51)
        {
            if terrain && blocker.predicate.pass_state {
                true
            } else {
                let center = f64::from(blocker.position.y);
                let half_height = f64::from(blocker.model_box.as_ref()?.size.y) * 0.5;
                let y = f64::from(actor_height);
                y < center - half_height || y > center + half_height
            }
        } else {
            pal3a_route_walkable(terrain, predicate, true)
        };
        Some(ScriptPathCell {
            walkable,
            clearance,
        })
    }

    /// Retail PAL3 408460 / PAL3A 409564 actor route request.
    pub(super) fn find_role_path(
        &self,
        layer: usize,
        start: Coord,
        end: Coord,
        min_clearance: u8,
        actor_height: f32,
    ) -> Result<Option<Vec<Coord>>> {
        let cell = |coord| self.actor_path_cell(layer, coord, min_clearance, actor_height);
        if !cell(start).is_some_and(|cell| cell.walkable) {
            return Ok(None);
        }
        let mut goal = end;
        if !cell(end).is_some_and(|cell| cell.walkable) {
            // Both finders keep the ray's output even when it reports failure.
            grid_ray(end, start, |coord| {
                let walkable =
                    self.path_cell_inputs(layer, coord)
                        .is_some_and(|(clearance, object)| {
                            let object = object.map(|object| object.predicate);
                            if self.pal3a {
                                pal3a_route_walkable(clearance > 1, object, false)
                            } else {
                                ScriptPathCell::from_object(clearance, object).walkable
                            }
                        });
                if walkable {
                    goal = coord;
                }
                walkable
            });
        }
        find_script_path(start, goal, cell)
    }

    /// Native 423880 embedded-object destructor: cancels queued tasks and resets inline
    /// metadata (`model_kind = 0`, `active = false`, `kind = 0`) without rewriting grid
    /// bytes or clearing cached box data; retained grid cells resolve through raw terrain.
    pub fn destroy_object(
        &mut self,
        slot: usize,
        queue: Option<&mut super::ScriptObjectQueue>,
    ) -> Result<()> {
        let object = self
            .objects
            .get_mut(slot)
            .and_then(|entry| entry.as_mut())
            .with_context(|| format!("Missing PAL3 mutable object slot {slot}"))?;
        if let Some(queue) = queue {
            queue.clear();
        }
        object.model_kind = 0;
        object.predicate.active = false;
        object.predicate.kind = 0;
        Ok(())
    }

    /// Type33 non-raster restoration: copies saved metadata and physical XYZ while preserving
    /// every occupancy grid cell, footprint, trigger rectangle, and layer assignment.
    pub fn apply_position_restoration(
        &mut self,
        slot: usize,
        plan: &ScriptPathPositionRestoration,
    ) -> Result<()> {
        let object = self
            .objects
            .get(slot)
            .and_then(|entry| entry.as_ref())
            .with_context(|| format!("Missing PAL3 mutable object slot {slot}"))?;
        ensure!(
            object.predicate.kind == 33 && plan.object.kind == 33,
            "Unverified PAL3 position-only restoration kind at slot {slot}"
        );
        ensure!(
            [plan.position.x, plan.position.y, plan.position.z]
                .iter()
                .all(|value| value.is_finite()),
            "Invalid PAL3 restored position at slot {slot}"
        );
        let object = self.objects[slot].as_mut().unwrap();
        object.predicate = plan.object;
        object.position = plan.position;
        Ok(())
    }

    /// Type5/7/34 two-raster restoration: atomically erases at `plan.erase`, publishes at
    /// `plan.publish`, then commits `plan.object` and `plan.final_position`.
    pub fn apply_restoration(
        &mut self,
        slot: usize,
        restored: &ScnNode,
        plan: &ScriptPathRestoration,
    ) -> Result<()> {
        ensure!(
            slot < 255,
            "PAL3 restoration slot {slot} exceeds verified range"
        );
        let object = self
            .objects
            .get(slot)
            .and_then(|entry| entry.as_ref())
            .with_context(|| format!("Missing PAL3 mutable object slot {slot}"))?;
        ensure!(
            object.predicate.kind == plan.object.kind && matches!(plan.object.kind, 5 | 7 | 34),
            "Unverified PAL3 object restoration kind at slot {slot}"
        );
        let layer = restored.nav_layer as u8 as usize;
        ensure!(
            layer == object.layer && layer < self.grids.len(),
            "Unverified PAL3 restoration layer {layer} at slot {slot}"
        );
        let origin = self.origins[layer];
        let scene = (self.scene.0.as_str(), self.scene.1.as_str());
        let local = object
            .model_box
            .as_ref()
            .with_context(|| format!("Missing native PAL3 model cache at slot {slot}"))?;
        let mut erase_fp = local
            .at_pose(restored, plan.erase.position, plan.erase.yaw, 0.)?
            .footprint_for_game(restored, object.model_kind, origin, 12., scene, self.game())?
            .with_context(|| format!("Missing erase footprint at slot {slot}"))?;
        let mut publish_fp = local
            .at_pose(restored, plan.publish.position, plan.publish.yaw, 0.)?
            .footprint_for_game(restored, object.model_kind, origin, 12., scene, self.game())?
            .with_context(|| format!("Missing publish footprint at slot {slot}"))?;
        erase_fp.publish(&mut self.grids[layer], u8::MAX)?;
        publish_fp.publish(&mut self.grids[layer], slot as u8)?;
        let object = self.objects[slot].as_mut().unwrap();
        object.predicate = plan.object;
        object.position = plan.final_position;
        object.yaw = plan.publish.yaw;
        object.footprint = Some(publish_fp);
        Ok(())
    }

    /// Type40 cross-layer restoration: atomically erases on `source_layer`, publishes on
    /// `destination_layer` using old SCN/cache, then commits saved metadata and final position.
    pub fn apply_layer_restoration(
        &mut self,
        slot: usize,
        current: &ScnNode,
        plan: &ScriptPathLayerRestoration,
    ) -> Result<()> {
        ensure!(
            slot < 255,
            "PAL3 layer restoration slot {slot} exceeds verified range"
        );
        let object = self
            .objects
            .get(slot)
            .and_then(|entry| entry.as_ref())
            .with_context(|| format!("Missing PAL3 mutable object slot {slot}"))?;
        ensure!(
            object.predicate.kind == 40 && plan.object.kind == 40,
            "Unverified PAL3 layer restoration kind at slot {slot}"
        );
        let scene = (self.scene.0.as_str(), self.scene.1.as_str());
        let prepared = if let Some(transfer) = &plan.transfer {
            ensure!(
                transfer.source_layer < self.grids.len()
                    && transfer.destination_layer < self.grids.len()
                    && transfer.source_layer == object.layer,
                "Unverified PAL3 layer transfer at slot {slot}"
            );
            let local = object
                .model_box
                .as_ref()
                .with_context(|| format!("Missing native PAL3 model cache at slot {slot}"))?;
            let erase_fp = local
                .at_pose(current, transfer.erase.position, transfer.erase.yaw, 0.)?
                .footprint_for_game(
                    current,
                    object.model_kind,
                    self.origins[transfer.source_layer],
                    12.,
                    scene,
                    self.game(),
                )?
                .with_context(|| format!("Missing erase footprint at slot {slot}"))?;
            let publish_fp = local
                .at_pose(current, transfer.publish.position, transfer.publish.yaw, 0.)?
                .footprint_for_game(
                    current,
                    object.model_kind,
                    self.origins[transfer.destination_layer],
                    12.,
                    scene,
                    self.game(),
                )?
                .with_context(|| format!("Missing publish footprint at slot {slot}"))?;
            Some((
                transfer.source_layer,
                transfer.destination_layer,
                erase_fp,
                publish_fp,
            ))
        } else {
            None
        };
        if let Some((source_layer, destination_layer, mut erase_fp, mut publish_fp)) = prepared {
            erase_fp.publish(&mut self.grids[source_layer], u8::MAX)?;
            publish_fp.publish(&mut self.grids[destination_layer], slot as u8)?;
            let object = self.objects[slot].as_mut().unwrap();
            object.layer = destination_layer;
            object.footprint = Some(publish_fp);
        }
        let object = self.objects[slot].as_mut().unwrap();
        object.predicate = plan.object;
        object.position = plan.final_position;
        Ok(())
    }

    /// Type22 switch navigation: atomically replays rasters across coordinate/grid layers
    /// and updates parent plus optional linked child metadata.
    pub fn apply_switch_navigation(
        &mut self,
        parent_slot: usize,
        parent_node: &ScnNode,
        linked: Option<(usize, &ScnNode)>,
        plan: &ScriptSwitchNavigation,
    ) -> Result<()> {
        let parent = self
            .objects
            .get(parent_slot)
            .and_then(|entry| entry.as_ref())
            .with_context(|| format!("Missing PAL3 mutable parent slot {parent_slot}"))?;
        ensure!(
            parent.predicate.kind == 22 && plan.object.kind == 22,
            "Unverified PAL3 type22 switch kind at slot {parent_slot}"
        );
        ensure!(
            plan.layer < self.grids.len(),
            "Unverified PAL3 type22 target layer {}",
            plan.layer
        );
        if let Some((linked_slot, _)) = linked {
            ensure!(
                self.objects
                    .get(linked_slot)
                    .and_then(|entry| entry.as_ref())
                    .is_some(),
                "Missing PAL3 mutable linked slot {linked_slot}"
            );
            if let Some(linked_plan) = &plan.linked {
                ensure!(
                    linked_plan.layer < self.grids.len(),
                    "Unverified PAL3 linked target layer {}",
                    linked_plan.layer
                );
            }
        }
        let scene = (self.scene.0.as_str(), self.scene.1.as_str());
        let mut prepared = Vec::with_capacity(plan.rasters.len());
        for raster in &plan.rasters {
            let slot = raster.source_ordinal as usize;
            ensure!(
                raster.coordinate_layer < self.origins.len()
                    && raster.grid_layer < self.grids.len(),
                "Unverified PAL3 switch raster layers at slot {slot}"
            );
            let node = if slot == parent_slot {
                parent_node
            } else if let Some((linked_slot, linked_node)) = linked.filter(|(s, _)| *s == slot) {
                let _ = linked_slot;
                linked_node
            } else {
                bail!("Unmatched PAL3 switch raster slot {slot}");
            };
            let target = self
                .objects
                .get(slot)
                .and_then(|entry| entry.as_ref())
                .with_context(|| format!("Missing PAL3 mutable raster slot {slot}"))?;
            let local = target
                .model_box
                .as_ref()
                .with_context(|| format!("Missing native PAL3 model cache at slot {slot}"))?;
            let footprint = local
                .at_pose(node, raster.pose.position, raster.pose.yaw, 0.)?
                .footprint_for_game(
                    node,
                    target.model_kind,
                    self.origins[raster.coordinate_layer],
                    12.,
                    scene,
                    self.game(),
                )?
                .with_context(|| format!("Missing switch raster footprint at slot {slot}"))?;
            let writer = if raster.remove { u8::MAX } else { slot as u8 };
            prepared.push((raster.grid_layer, writer, slot, footprint));
        }
        for (grid_layer, writer, slot, mut footprint) in prepared {
            footprint.publish(&mut self.grids[grid_layer], writer)?;
            if writer != u8::MAX {
                self.objects[slot].as_mut().unwrap().footprint = Some(footprint);
            }
        }
        let parent = self.objects[parent_slot].as_mut().unwrap();
        parent.predicate = plan.object;
        parent.layer = plan.layer;
        parent.position = plan.position;
        if let (Some((linked_slot, _)), Some(linked_plan)) = (linked, &plan.linked) {
            let child = self.objects[linked_slot].as_mut().unwrap();
            child.layer = linked_plan.layer;
            child.position = linked_plan.pose.position;
            child.yaw = linked_plan.pose.yaw;
        }
        Ok(())
    }

    /// Derives the native 42c280 type37 variant filename (`bridge.pol` -> `bridg2.pol`,
    /// `gate.cvd` -> `gat2.pol` when `enabled == 0`; original name when `enabled != 0`).
    pub fn type37_variant_name(name: &str, enabled: u8) -> String {
        if enabled != 0 {
            return name.to_string();
        }
        let stem = name.split('.').next().unwrap_or(name);
        let mut bytes = stem.as_bytes().to_vec();
        if let Some(last) = bytes.last_mut() {
            *last = b'2';
        }
        let mut out = String::from_utf8_lossy(&bytes).into_owned();
        out.push_str(".pol");
        out
    }

    /// Type37 model switch (`42c280`): atomically erases old footprint if `old_model_kind != 0`,
    /// replaces `model_box`/`model_kind`, publishes new footprint, then updates `pass_state`.
    pub fn apply_type37_model_switch(
        &mut self,
        slot: usize,
        node: &ScnNode,
        enabled: u8,
        new_box: ScriptPathBox,
        new_model_kind: u32,
    ) -> Result<()> {
        ensure!(
            slot < 255,
            "PAL3 type37 model switch slot {slot} exceeds verified range"
        );
        let object = self
            .objects
            .get(slot)
            .and_then(|entry| entry.as_ref())
            .with_context(|| format!("Missing PAL3 mutable object slot {slot}"))?;
        ensure!(
            object.predicate.kind == 37 && node.node_type as u8 == 37,
            "Unverified PAL3 type37 model switch kind at slot {slot}"
        );
        // Native 429db0 returns without initializing the stack OBB when model_kind == 0,
        // so failed model loads cannot safely rasterize a deterministic footprint.
        ensure!(
            matches!(new_model_kind, 2 | 3),
            "Unverified PAL3 type37 replacement model kind {new_model_kind} at slot {slot}"
        );
        let layer = object.layer;
        ensure!(
            layer < self.grids.len(),
            "Unverified PAL3 type37 model switch layer {layer} at slot {slot}"
        );
        let origin = self.origins[layer];
        let scene = (self.scene.0.as_str(), self.scene.1.as_str());
        let erase_fp = if object.model_kind != 0 {
            let old_local = object
                .model_box
                .as_ref()
                .with_context(|| format!("Missing native PAL3 model cache at slot {slot}"))?;
            old_local
                .at_pose(node, object.position, object.yaw, 0.)?
                .footprint_for_game(node, object.model_kind, origin, 12., scene, self.game())?
        } else {
            None
        };
        let publish_fp = new_box
            .at_pose(node, object.position, object.yaw, 0.)?
            .footprint_for_game(node, new_model_kind, origin, 12., scene, self.game())?;
        if let Some(mut erase_fp) = erase_fp {
            erase_fp.publish(&mut self.grids[layer], u8::MAX)?;
        }
        if let Some(mut publish_fp) = publish_fp {
            publish_fp.publish(&mut self.grids[layer], slot as u8)?;
            self.objects[slot].as_mut().unwrap().footprint = Some(publish_fp);
        }
        let object = self.objects[slot].as_mut().unwrap();
        object.model_box = Some(new_box);
        object.model_kind = new_model_kind;
        object.predicate.pass_state = enabled != 0;
        Ok(())
    }

    /// Type23 global restore fanout (`42b5b0` -> `42c730`): converts `switched` to
    /// `enabled = u8::from(switched == 0)` and switches all registered valid-layer type37
    /// objects in source-ordinal order, including inactive ones (preserving `active`).
    pub fn apply_type23_global_switch(
        &mut self,
        nodes: &[ScnNode],
        switched: u8,
        mut resolve_model: impl FnMut(usize, &ScnNode, u8) -> Result<(ScriptPathBox, u32)>,
    ) -> Result<Vec<usize>> {
        ensure!(
            nodes.len() == self.objects.len(),
            "PAL3 type23 global switch source node count mismatch"
        );
        let enabled = u8::from(switched == 0);
        let mut switched_slots = Vec::new();
        for slot in 0..self.objects.len() {
            let Some(object) = self.objects[slot].as_ref() else {
                continue;
            };
            if object.predicate.kind != 37 {
                continue;
            }
            let (new_box, new_model_kind) = resolve_model(slot, &nodes[slot], enabled)?;
            self.apply_type37_model_switch(slot, &nodes[slot], enabled, new_box, new_model_kind)?;
            switched_slots.push(slot);
        }
        Ok(switched_slots)
    }

    /// Direct type37 restore (`42b5b0`): copies saved metadata without switching the model,
    /// touching occupancy grids, or changing the global switch state.
    pub fn apply_type37_direct_restoration(
        &mut self,
        slot: usize,
        restored: &ScnNode,
    ) -> Result<()> {
        let object = self
            .objects
            .get_mut(slot)
            .and_then(|entry| entry.as_mut())
            .with_context(|| format!("Missing PAL3 mutable object slot {slot}"))?;
        ensure!(
            object.predicate.kind == 37 && restored.node_type as u8 == 37,
            "Unverified PAL3 direct type37 restoration kind at slot {slot}"
        );
        object.predicate = ScriptPathObject::restored_for_node(restored);
        Ok(())
    }

    pub fn apply_object_event(&mut self, slot: usize, event: ScriptObjectEvent) -> Result<()> {
        let object = self
            .objects
            .get_mut(slot)
            .and_then(|entry| entry.as_mut())
            .with_context(|| format!("Missing PAL3 mutable object slot {slot}"))?;
        match event {
            ScriptObjectEvent::PassState(value) => object.predicate.pass_state = value != 0,
            ScriptObjectEvent::Activity(value) => object.predicate.active = value != 0,
            ScriptObjectEvent::Footprint(_) | ScriptObjectEvent::MoveFootprint(_) => {
                bail!("PAL3 queued footprint redraw requires live model-pose ownership")
            }
        }
        Ok(())
    }

    /// Applies a queued object event using an explicit live model pose `(position, yaw, roll)`.
    pub fn apply_object_event_at_pose(
        &mut self,
        slot: usize,
        node: &ScnNode,
        position: Vec3,
        yaw: f32,
        roll: f32,
        event: ScriptObjectEvent,
    ) -> Result<()> {
        match event {
            ScriptObjectEvent::PassState(_) | ScriptObjectEvent::Activity(_) => {
                self.apply_object_event(slot, event)
            }
            ScriptObjectEvent::Footprint(remove) | ScriptObjectEvent::MoveFootprint(remove) => {
                ensure!(
                    slot < 255,
                    "PAL3 queued footprint slot {slot} exceeds verified range"
                );
                let object = self
                    .objects
                    .get(slot)
                    .and_then(|entry| entry.as_ref())
                    .with_context(|| format!("Missing PAL3 mutable object slot {slot}"))?;
                let layer = object.layer;
                ensure!(
                    layer < self.grids.len(),
                    "Unverified PAL3 queued footprint layer {layer} at slot {slot}"
                );
                if node.name.eq_ignore_ascii_case("g01.cvd")
                    || (object.model_kind == 4 && node.name == "+4")
                {
                    return Ok(());
                }
                let local = object
                    .model_box
                    .as_ref()
                    .with_context(|| format!("Missing native PAL3 model cache at slot {slot}"))?;
                let scene = (self.scene.0.as_str(), self.scene.1.as_str());
                let footprint = local
                    .at_pose(node, position, yaw, roll)?
                    .footprint_for_game(
                        node,
                        object.model_kind,
                        self.origins[layer],
                        12.,
                        scene,
                        self.game(),
                    )?;
                if let Some(mut footprint) = footprint {
                    footprint.publish(
                        &mut self.grids[layer],
                        if remove == 0 { slot as u8 } else { u8::MAX },
                    )?;
                    self.objects[slot].as_mut().unwrap().footprint = Some(footprint);
                }
                if event == ScriptObjectEvent::MoveFootprint(0) {
                    self.objects[slot].as_mut().unwrap().position = position;
                }
                Ok(())
            }
        }
    }

    /// Native 538d60 matching-scene record dispatcher: case-insensitive scene match,
    /// full-DWORD exclusion check cleared on matching return, first matching source ordinal
    /// (even inactive), repeated saved IDs in order, and fail-closed changed-kind rejection.
    pub fn restore_saved_records(
        &mut self,
        scene: (&str, &str),
        nodes: &[ScnNode],
        records: &[ScriptSavedRecord<'_>],
        exclusions: &mut Vec<u32>,
    ) -> Result<Vec<usize>> {
        if !self.scene.0.eq_ignore_ascii_case(scene.0)
            || !self.scene.1.eq_ignore_ascii_case(scene.1)
        {
            return Ok(Vec::new());
        }
        ensure!(
            nodes.len() == self.objects.len(),
            "PAL3 saved restoration source node count mismatch"
        );
        let mut applied = Vec::new();
        for record in records {
            let saved_id = u32::from(record.node.index as u8);
            if exclusions.contains(&saved_id) {
                continue;
            }
            let Some(slot) = nodes
                .iter()
                .position(|node| u32::from(node.index as u8) == saved_id)
            else {
                continue;
            };
            let current_position = self
                .object(slot)
                .with_context(|| format!("Missing PAL3 mutable object slot {slot}"))?
                .position;
            match record.node.node_type as u8 {
                33 => {
                    let plan = ScriptPathPositionRestoration::new(&nodes[slot], record.node)?;
                    self.apply_position_restoration(slot, &plan)?;
                }
                5 | 7 | 34 => {
                    let plan = ScriptPathRestoration::new(
                        &nodes[slot],
                        record.node,
                        current_position,
                        record.work_state,
                    )?;
                    self.apply_restoration(slot, record.node, &plan)?;
                }
                37 => self.apply_type37_direct_restoration(slot, record.node)?,
                kind => bail!("Unverified PAL3 saved restoration kind {kind} at slot {slot}"),
            }
            applied.push(slot);
        }
        exclusions.clear();
        Ok(applied)
    }
}

#[derive(Clone, Debug)]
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

fn pal3a_route_walkable(terrain: bool, object: Option<ScriptPathObject>, actor: bool) -> bool {
    let Some(object) = object.filter(|object| object.active) else {
        return terrain;
    };
    match object.kind {
        5 | 7 | 19 | 22 | 34 | 37 | 38 | 40 | 54 => terrain || object.pass_state,
        56 if actor => terrain || object.pass_state,
        11 if object.substate == 1_f32.to_bits() => terrain || object.pass_state,
        _ => terrain && object.pass_state,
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
    grid_ray(start, end, |coord| {
        cell(coord).is_some_and(|cell| cell.walkable)
    })
}

// Visit from the first cell up to, but not including, the second.
fn grid_ray(start: Coord, end: Coord, mut visit: impl FnMut(Coord) -> bool) -> bool {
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
        if !visit(position) {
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
#[path = "script_path_tests.rs"]
mod tests;
