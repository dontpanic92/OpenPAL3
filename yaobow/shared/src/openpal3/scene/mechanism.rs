//! Clean-room PAL3 mechanism rules, traced in the supplied original executable.
//! SCE 124: 0x438350; SCE 126: 0x438390; dispatcher: 0x424c20.
//! Type 23: 0x425b25..0x425c86, completion/link: 0x429396..0x42953d.
//! Type 22: 0x4259d9..0x425a88, motion: 0x428a66..0x428ba7 (30 units/s).
//! Types 7/8: 0x4251a4, 0x427edd; type 31: 0x4263c6, 0x42971c.
//! Type 5 path motion: 0x41f120/0x427444..0x427cda; type 41: 0x426b7e/0x429917.
//! Plates/hazards: 0x426273/0x429547; linked CVD/movers: 0x42594a/0x42652b.
//! Type 24 pickups: 0x425e36/0x4289e8; type 26 chests: 0x425f40/0x428bac.
//! Boarding: 0x42b450/0x42b510; manual switch action: 0x425c89/0x42924b.
//! PAL3 switch mode 2 runs the native world-rotation/quake cue.
//! Other mechanism camera cues and sound actions are not reproduced here.

use serde::{Deserialize, Serialize};

use crate::GameType;
use crate::openpal3::loaders::scn_loader::ScnNode;
use crate::openpal3::scene::path::Polyline;
use radiance::math::Vec3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MechanismState {
    pub remaining: u8,
    pub switched: u8,
    pub height: f32,
    pub raised: bool,
    pub motion: Option<f32>,
    pub animation_time: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch_pass_state: Option<bool>,
    #[serde(default)]
    pub native: Option<NativeState>,
    #[serde(default)]
    pub layer: Option<u16>,
    #[serde(default)]
    pub platform: Option<PlatformState>,
    #[serde(default)]
    pub interaction: Option<SwitchInteraction>,
    #[serde(default)]
    pub action: Option<MechanismAction>,
    #[serde(default)]
    pub hazard: Option<HazardState>,
    #[serde(default)]
    pub chest: Option<ChestState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pal3a_saved_object_status: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving_floor: Option<MovingFloorState>,
    #[serde(skip)]
    pub switch_camera: Option<SwitchCamera>,
}

#[derive(Debug, Clone)]
pub struct SwitchCamera {
    pub from: Vec3,
    pub target: Vec3,
    pub elapsed: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MovingFloorState {
    pub phase: u32,
    pub passable: bool,
    #[serde(default)]
    busy: bool,
    #[serde(skip)]
    motion: Option<MovingFloorMotion>,
    #[serde(skip)]
    link_wait: Option<f32>,
}

#[derive(Debug, Clone)]
struct MovingFloorMotion {
    start: f32,
    velocity: f32,
}

struct MovingFloorConfig {
    velocity: f32,
    acceleration: f32,
    travel: f32,
    link_delay: f32,
    toggle_pass: bool,
    initial_pass: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChestState {
    pub attempts: u8,
    pub phase: ChestPhase,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ChestPhase {
    Closed,
    Approach(ApproachInteraction),
    Action {
        player: String,
        #[serde(skip)]
        started: bool,
    },
    Opening {
        role: i32,
        elapsed: f32,
    },
    Opened,
}

#[derive(Debug, PartialEq)]
pub struct ChestReward {
    pub role: i32,
    pub experience: i32,
    pub favor: i32,
    pub pal3a_exp_percent: Option<i32>,
}

impl ChestState {
    pub fn try_open_pal3a(
        &mut self,
        color: usize,
        role: usize,
        rng: &mut dyn FnMut() -> u16,
    ) -> (bool, u16) {
        let variant = pal3a_chest_dialogue_variant(rng());
        let category = pal3a_chest_category(color, role);
        if pal3a_chest_chance([100, 70, 0][category], rng) {
            self.attempts = 0;
            return (true, variant);
        }
        if pal3a_chest_chance([0, 10, 50][category], rng) {
            self.attempts = 3;
        } else {
            self.attempts = 0;
        }
        (false, variant)
    }

    pub fn pal3a_exp_percent(
        &self,
        color: usize,
        role: usize,
        rng: &mut dyn FnMut() -> u16,
    ) -> (i32, Option<u16>) {
        let variant = pal3a_chest_dialogue_variant(rng());
        let category = pal3a_chest_category(color, role);
        let chance = if role == 1 {
            [100, 70, 40]
        } else {
            [80, 50, 20]
        }[category];
        if !pal3a_chest_chance(chance, rng) {
            return (0, None);
        }
        (
            (if role == 1 { [10, 5, 3] } else { [10, 5, 0] })[category],
            Some(variant),
        )
    }

    pub fn try_open(&mut self, color: usize, role: usize, roll: u16) -> bool {
        // Original 0x428ccb..0x428cf4 indexes the packed SCN color, not the model name.
        const THRESHOLDS: [[u16; 5]; 5] = [
            [50, 50, 50, 80, 30],
            [50, 50, 30, 50, 80],
            [80, 30, 50, 50, 50],
            [30, 50, 80, 50, 50],
            [50, 80, 50, 30, 50],
        ];
        let opened = roll % 100 <= THRESHOLDS[color][role];
        if !opened {
            self.attempts = self.attempts.saturating_add(1).min(3);
        }
        opened
    }

    pub fn reward(&self, role: i32) -> ChestReward {
        ChestReward {
            role,
            experience: [55, 33, 11]
                .get(self.attempts as usize)
                .copied()
                .unwrap_or(0),
            favor: if self.attempts >= 3 && role != 0 {
                -2
            } else {
                0
            },
            pal3a_exp_percent: None,
        }
    }
}

fn pal3a_chest_dialogue_variant(roll: u16) -> u16 {
    // Both PAL3A callbacks bucket the first RNG draw into dialogue variants.
    (roll % 28) / 10
}

fn pal3a_chest_category(color: usize, role: usize) -> usize {
    const CATEGORIES: [[usize; 5]; 5] = [
        [2, 0, 1, 1, 1],
        [0, 1, 1, 1, 2],
        [1, 1, 1, 2, 0],
        [1, 1, 2, 0, 1],
        [1, 2, 0, 1, 1],
    ];
    CATEGORIES
        .get(color)
        .and_then(|row| row.get(role))
        .copied()
        .unwrap_or(0)
}

fn pal3a_chest_chance(percent: i32, rng: &mut dyn FnMut() -> u16) -> bool {
    if percent <= 0 {
        return false;
    }
    if percent >= 100 {
        return true;
    }
    // 0x43268c stores f32 before fistp; 10.24 maps percent to 1024.
    let threshold = (percent as f32 * 10.24f32).round_ties_even() as u16;
    rng() % 1024 < threshold
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HazardState {
    pub elapsed: f32,
    pub swing: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionPhase {
    Idle,
    Approach,
    Animating,
    Moving,
    Complete,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MechanismAction {
    pub phase: ActionPhase,
    pub player: Option<String>,
    pub position: Vec3,
    origin: Vec3,
    target: Vec3,
    elapsed: f32,
    pub animation_complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PickupState {
    pub claimed: bool,
    pub interaction: Option<ApproachInteraction>,
    #[serde(skip)]
    pub waiting_for_script: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApproachInteraction {
    pub player: String,
    pub target: Vec3,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub route: Vec<Vec3>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransportState {
    pub phase: TransportPhase,
    pub distance: f32,
    pub rider: Option<String>,
    pub approach: Option<ApproachInteraction>,
    pub exit: Option<Vec3>,
    pub waypoint: usize,
    pub direction: i8,
    pub elapsed: f32,
    pub duration: f32,
    pub incoming: Vec3,
    pub position: Vec3,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum TransportPhase {
    Start,
    End,
    Boarding,
    Outbound,
    Return,
    Disembarking,
    Select,
    Segment,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformState {
    pub rider: Option<String>,
    pub boarding_pending: bool,
    #[serde(default)]
    pub pickup: Option<PickupState>,
    #[serde(default)]
    pub transport: Option<TransportState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchInteraction {
    pub player: String,
    pub target: Vec3,
    pub phase: SwitchPhase,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub route: Vec<Vec3>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SwitchPhase {
    Approach,
    Action {
        #[serde(skip)]
        started: bool,
    },
    Animating,
    FloorCutaway {
        remaining: f32,
        dispatched: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeState {
    pub active: bool,
    pub rotation: f32,
    pub rotation_target: Option<f32>,
    pub movement: Option<Movement>,
    pub completed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Movement {
    from: f32,
    to: f32,
    elapsed: f32,
    duration: f32,
}

impl Movement {
    fn new(from: f32, to: f32, duration: f32) -> Self {
        Self {
            from,
            to,
            elapsed: 0.,
            duration,
        }
    }

    fn update(&mut self, delta_sec: f32) -> (f32, bool) {
        self.elapsed = (self.elapsed + delta_sec).min(self.duration);
        let fraction = if self.duration > 0. {
            self.elapsed / self.duration
        } else {
            1.
        };
        // Native action type 1, 0x42f4d2: half-cosine easing.
        let weight = (1. - (std::f32::consts::PI * fraction).cos()) * 0.5;
        (
            self.from * (1. - weight) + self.to * weight,
            self.elapsed >= self.duration,
        )
    }
}

pub struct Mechanism {
    pub id: u16,
    pub kind: u16,
    pub active: bool,
    pub layer: u16,
    pub position: radiance::math::Vec3,
    pub state: MechanismState,
    pub target: u16,
    proc_id: u32,
    mode: i32,
    persistent_switch: bool,
    switch_controls_pass_state: bool,
    switch_camera_target: Option<Vec3>,
    selector_motion: Option<(Vec3, Vec3)>,
    moving_floor: Option<MovingFloorConfig>,
    target_height: f32,
    path: Option<Polyline>,
    rotation: f32,
    amplitude: f32,
    sound: String,
}

#[derive(Debug, PartialEq)]
pub enum Activation {
    Ignored,
    Script(u32),
    Started,
    Interact,
}

impl Mechanism {
    pub(super) fn chest_approach_target(&self, position: Vec3, width: f32) -> Vec3 {
        // Native 425f75: the chest's front, not the actor-to-chest direction.
        let angle = f64::from(self.rotation) * f64::from(std::f32::consts::PI / 180.);
        let distance = width * 0.5 + 24.;
        Vec3::new(
            position.x + (-angle.cos() as f32) * distance,
            position.y,
            position.z + (angle.sin() * f64::from(distance)) as f32,
        )
    }

    pub fn from_node(node: &ScnNode, game: GameType) -> Option<Self> {
        let water_plate =
            game == GameType::PAL3A && node.node_type == 33 && node.linked_object_id != u16::MAX;
        let selector = game == GameType::PAL3A && node.node_type == 8;
        let triggered_cvd =
            game == GameType::PAL3 && node.node_type == 17 && node.ladder_nav_coord1.1 != 0;
        let moving_floor = game == GameType::PAL3A && node.node_type == 49;
        let floor_contact = game == GameType::PAL3A && node.node_type == 0;
        let floor_switch =
            game == GameType::PAL3A && node.node_type == 27 && node.linked_object_id != u16::MAX;
        if !matches!(
            node.node_type,
            5 | 7 | 8 | 19 | 22 | 23 | 24 | 26 | 28 | 29 | 31 | 34 | 41
        ) && !triggered_cvd
            && !water_plate
            && !moving_floor
            && !floor_contact
            && !floor_switch
        {
            return None;
        }
        if node.node_type == 26 && node.nav_layer >> 8 >= 5 {
            return None;
        }
        let layer = if node.node_type == 26 || floor_switch || floor_contact {
            node.nav_layer & 0xff
        } else {
            Self::unpack_loot_layer(game, node.node_type, node.nav_layer)
        };
        let path = (node.node_type == 5)
            .then(|| Polyline::new(&node.path_waypoints))
            .flatten();
        if node.node_type == 5 && path.is_none() {
            log::warn!("PAL3 path transport {} has no valid path", node.index);
            return None;
        }
        if game == GameType::PAL3
            && node.node_type == 23
            && !matches!(node.ladder_nav_coord2.0, 0 | 1 | 2)
        {
            log::warn!(
                "PAL3 switch {} has an unsupported special effect parameter",
                node.index
            );
        }
        let switch_camera_target = (game == GameType::PAL3
            && node.node_type == 23
            && node.ladder_nav_coord2.0 == 2)
            .then(|| {
                let z = node
                    .b49
                    .get(..4)
                    .and_then(|bytes| bytes.try_into().ok())
                    .map_or(0, i32::from_le_bytes);
                Vec3::new(
                    node.ladder_nav_coord2.1 as f32,
                    node.ladder_switch_layer as f32,
                    z as f32,
                )
            });
        Some(Self {
            id: node.index,
            kind: node.node_type,
            active: node.active != 0,
            layer,
            position: node.position,
            state: MechanismState {
                pal3a_saved_object_status: None,
                remaining: node.remaining_triggers,
                switched: node.switch_state,
                height: node.position.y,
                raised: false,
                motion: None,
                animation_time: None,
                switch_pass_state: None,
                native: (!selector && matches!(node.node_type, 7 | 8 | 31)).then_some(
                    NativeState {
                        active: node.active != 0,
                        rotation: node.rotation,
                        rotation_target: None,
                        movement: None,
                        completed: false,
                    },
                ),
                layer: Some(layer),
                platform: matches!(node.node_type, 5 | 22 | 24 | 41).then_some(PlatformState {
                    rider: None,
                    boarding_pending: false,
                    pickup: matches!(node.node_type, 24 | 41).then_some(PickupState {
                        claimed: false,
                        interaction: None,
                        waiting_for_script: false,
                    }),
                    transport: (node.node_type == 5).then_some(TransportState {
                        phase: TransportPhase::Start,
                        distance: 0.,
                        rider: None,
                        approach: None,
                        exit: None,
                        waypoint: 0,
                        direction: 1,
                        elapsed: 0.,
                        duration: 0.,
                        incoming: Vec3::new(0., 0., 1.),
                        position: node
                            .path_waypoints
                            .first()
                            .copied()
                            .unwrap_or(node.position),
                    }),
                }),
                interaction: None,
                action: (water_plate || selector || matches!(node.node_type, 19 | 29 | 34))
                    .then_some(MechanismAction {
                        phase: ActionPhase::Idle,
                        player: None,
                        position: node.position,
                        origin: node.position,
                        target: node.position,
                        elapsed: 0.,
                        animation_complete: false,
                    }),
                hazard: (node.node_type == 28).then_some(HazardState {
                    elapsed: 0.,
                    swing: 0.,
                }),
                chest: (node.node_type == 26).then_some(ChestState {
                    attempts: 0,
                    phase: ChestPhase::Closed,
                }),
                moving_floor: moving_floor.then(|| MovingFloorState {
                    phase: 0,
                    passable: node.pal3a_moving_floor_initial_pass(),
                    busy: false,
                    motion: None,
                    link_wait: None,
                }),
                switch_camera: None,
            },
            target: node.linked_object_id,
            proc_id: node.sce_proc_id,
            mode: if matches!(node.node_type, 5 | 28) {
                node.ladder_nav_coord1.0
            } else {
                node.ladder_nav_coord1.1
            },
            persistent_switch: node.ladder_nav_coord1.0 != 0,
            switch_controls_pass_state: node.node_type == 23
                && if game == GameType::PAL3A {
                    f32::from_bits(node.ladder_nav_coord1.0 as u32) == 1.
                } else {
                    node.ladder_nav_coord1.0 == 1
                },
            switch_camera_target,
            selector_motion: selector.then(|| {
                let float = |bits: i32| f32::from_bits(bits as u32);
                let offset = Vec3::new(
                    float(node.ladder_nav_coord1.0),
                    float(node.ladder_nav_coord1.1),
                    float(node.ladder_nav_coord2.0),
                );
                let rate = Vec3::new(
                    float(node.ladder_nav_coord2.1),
                    float(node.ladder_switch_layer),
                    node.b49
                        .get(..4)
                        .and_then(|bytes| bytes.try_into().ok())
                        .map_or(0., f32::from_le_bytes),
                );
                (offset, rate)
            }),
            moving_floor: moving_floor.then(|| MovingFloorConfig {
                velocity: f32::from_bits(node.ladder_nav_coord1.0 as u32),
                acceleration: f32::from_bits(node.ladder_nav_coord1.1 as u32),
                travel: f32::from_bits(node.ladder_nav_coord2.0 as u32).abs(),
                link_delay: f32::from_bits(node.ladder_nav_coord2.1 as u32),
                toggle_pass: f32::from_bits(node.ladder_switch_layer as u32) as i32 > 0,
                initial_pass: node.pal3a_moving_floor_initial_pass(),
            }),
            target_height: node.ladder_nav_coord1.0 as f32,
            path,
            rotation: node.rotation,
            amplitude: node.ladder_nav_coord1.1 as f32,
            sound: {
                let bytes: Vec<_> = node
                    .dw184
                    .iter()
                    .skip(1)
                    .take(4)
                    .flat_map(|v| v.to_le_bytes())
                    .take_while(|&b| b != 0)
                    .collect();
                String::from_utf8_lossy(&bytes).into_owned()
            },
        })
    }

    fn unpack_loot_layer(game: GameType, kind: u16, layer: u16) -> u16 {
        if game == GameType::PAL3A && matches!(kind, 24 | 41) {
            layer & 0xff
        } else {
            layer
        }
    }

    pub fn restore(&mut self, state: &MechanismState, game: GameType) {
        let initial_native = self.state.native.clone();
        let initial_platform = self.state.platform.clone();
        let initial_action = self.state.action.clone();
        let initial_hazard = self.state.hazard.clone();
        let initial_chest = self.state.chest.clone();
        let initial_moving_floor = self.state.moving_floor.clone();
        self.state = state.clone();
        self.state.switch_camera = None;
        if self.state.native.is_none() {
            self.state.native = initial_native;
        }
        if let Some(native) = &self.state.native {
            self.active = native.active;
        }
        if self.state.platform.is_none() {
            self.state.platform = initial_platform;
        }
        if self.state.action.is_none() {
            self.state.action = initial_action;
        }
        if self.state.hazard.is_none() {
            self.state.hazard = initial_hazard;
        }
        if self.state.chest.is_none() {
            self.state.chest = initial_chest;
        }
        if self.state.moving_floor.is_none() {
            self.state.moving_floor = initial_moving_floor;
        }
        if let (Some(config), Some(floor)) = (&self.moving_floor, &mut self.state.moving_floor) {
            // PAL3A restores the busy flag and pose, but not queued floor work.
            floor.passable = config.initial_pass;
            floor.motion = None;
            floor.link_wait = None;
        }
        if matches!(self.kind, 24 | 41)
            && self
                .state
                .platform
                .as_ref()
                .is_none_or(|state| state.pickup.is_none())
        {
            self.state.platform = Some(PlatformState {
                rider: None,
                boarding_pending: false,
                pickup: Some(PickupState {
                    claimed: false,
                    interaction: None,
                    waiting_for_script: false,
                }),
                transport: None,
            });
        }
        if self.kind == 5
            && self
                .state
                .platform
                .as_ref()
                .is_none_or(|state| state.transport.is_none())
        {
            self.state.platform = Some(PlatformState {
                rider: None,
                boarding_pending: false,
                pickup: None,
                transport: Some(TransportState {
                    phase: TransportPhase::Start,
                    distance: 0.,
                    rider: None,
                    approach: None,
                    exit: None,
                    waypoint: 0,
                    direction: 1,
                    elapsed: 0.,
                    duration: 0.,
                    incoming: Vec3::new(0., 0., 1.),
                    position: self
                        .path
                        .as_ref()
                        .map(Polyline::first)
                        .unwrap_or(self.position),
                }),
            });
        }
        if self.pickup_claimed() {
            self.active = false;
        }
        self.layer = self
            .state
            .layer
            .map(|layer| Self::unpack_loot_layer(game, self.kind, layer))
            .unwrap_or_else(|| {
                if self.kind == 22 && self.mode != 0 {
                    u16::from(self.state.raised)
                } else {
                    self.layer
                }
            });
        self.state.layer = Some(self.layer);
        if let Some(SwitchInteraction {
            phase: SwitchPhase::Action { started },
            ..
        }) = &mut self.state.interaction
        {
            *started = false;
        }
    }

    pub fn restore_raised(&mut self) {
        self.state.height = self.target_height;
        self.state.raised = true;
        if self.mode != 0 {
            self.layer = 1;
            self.state.layer = Some(1);
        }
    }

    pub fn activate(&mut self, scripted: bool) -> Activation {
        if self.kind == 17 {
            // PAL3's type-17 action latches on the first script trigger.
            if !scripted || self.state.switched != 0 || self.state.animation_time.is_some() {
                return Activation::Ignored;
            }
            self.state.switched = 1;
            self.state.animation_time = Some(0.);
            return Activation::Started;
        }
        // Explicit Trigger ignores visibility/active, but not the use counter.
        if self.state.remaining == 0 || (!scripted && !self.active) {
            return Activation::Ignored;
        }
        if matches!(self.kind, 5 | 24 | 26 | 27 | 41) {
            return Activation::Ignored;
        }
        if self.kind == 0 {
            if scripted {
                return Activation::Ignored;
            }
            if self.state.remaining != u8::MAX {
                self.state.remaining -= 1;
            }
            return Activation::Started;
        }
        if let (Some(config), Some(floor)) = (&self.moving_floor, &mut self.state.moving_floor) {
            if !scripted || floor.busy || floor.link_wait.is_some() {
                return Activation::Ignored;
            }
            floor.phase += 1;
            floor.busy = true;
            floor.motion = Some(MovingFloorMotion {
                start: self.state.height,
                velocity: if floor.phase % 2 == 1 {
                    config.velocity
                } else {
                    -config.velocity
                },
            });
            floor.link_wait = (self.target != u16::MAX).then_some(config.link_delay);
            return Activation::Started;
        }
        if self.kind == 28 {
            if !scripted || self.mode != 1 {
                return Activation::Ignored;
            }
            self.state.switched = u8::from(self.state.switched == 0);
            return Activation::Started;
        }
        if let Some(action) = &mut self.state.action {
            if action.phase != ActionPhase::Idle {
                return Activation::Ignored;
            }
            if matches!(self.kind, 29 | 33) {
                return if scripted {
                    Activation::Ignored
                } else {
                    Activation::Interact
                };
            }
            if !scripted {
                return Activation::Ignored;
            }
            action.elapsed = 0.;
            if let Some((offset, _)) = self.selector_motion {
                let direction = if self.state.switched == 0 { 1. } else { -1. };
                action.target = Vec3::add(&action.position, &Vec3::scalar_mul(direction, &offset));
                action.phase = ActionPhase::Moving;
                return Activation::Started;
            }
            if self.kind == 19 {
                action.phase = ActionPhase::Animating;
                self.state.animation_time = Some(0.);
            } else {
                action.phase = ActionPhase::Moving;
                action.origin = action.position;
                // 0x426570 uses the authored value directly in x87 sin/cos,
                // unlike the degree-to-radian conversion in the model transform.
                let distance = if self.target_height > 0. {
                    self.target_height
                } else {
                    120.
                };
                let (sin, cos) = (self.rotation as f64).sin_cos();
                // Native spills sin, but keeps the Z product extended through translation.
                action.target = Vec3::new(
                    action.position.x + (cos * distance as f64) as f32,
                    action.position.y,
                    (action.position.z as f64 + sin as f32 as f64 * distance as f64) as f32,
                );
                if self.state.remaining != u8::MAX {
                    self.state.remaining -= 1;
                }
            }
            return Activation::Started;
        }
        if self.kind == 23 {
            if self.state.animation_time.is_some() || self.state.interaction.is_some() {
                return Activation::Ignored;
            }
            if !scripted {
                match self.mode {
                    0 => return Activation::Interact,
                    2 if self.proc_id != 0 => return Activation::Script(self.proc_id),
                    _ => return Activation::Ignored,
                }
            } else if self.mode == 0 {
                return Activation::Ignored;
            }
            self.start_switch_animation();
        } else if matches!(self.kind, 7 | 8 | 31) {
            let native = self.state.native.as_mut().unwrap();
            if !scripted || native.rotation_target.is_some() || native.completed {
                return Activation::Ignored;
            }
            if self.kind == 31 {
                // Retriggers still call the proc. Deactivation after the first
                // movement prevents subsequent native queued moves from running.
                if native.movement.is_none() {
                    native.movement = Some(Movement::new(
                        self.state.height,
                        self.target_height,
                        (self.target_height - self.state.height).abs() * 0.25,
                    ));
                }
            } else {
                native.rotation_target = Some(native.rotation + 90.);
            }
        } else {
            if !scripted || self.state.motion.is_some() {
                return Activation::Ignored;
            }
            self.state.motion = Some(if self.state.raised {
                self.position.y
            } else {
                self.target_height
            });
            if let Some(platform) = &mut self.state.platform {
                platform.boarding_pending = true;
                platform.rider = None;
            }
        }
        if self.kind != 31 && self.state.remaining != u8::MAX {
            self.state.remaining -= 1;
        }
        Activation::Started
    }

    pub fn flip_manual_switch(&mut self) {
        self.state.switched = u8::from(self.state.switched == 0);
        if self.state.remaining != u8::MAX {
            self.state.remaining -= 1;
        }
    }

    pub fn begin_switch_action(&mut self) {
        self.flip_manual_switch();
        if let Some(interaction) = &mut self.state.interaction {
            interaction.phase = SwitchPhase::Action { started: false };
        }
    }

    pub fn start_switch_animation(&mut self) {
        self.state.animation_time = Some(0.);
        if let Some(interaction) = &mut self.state.interaction {
            interaction.phase = SwitchPhase::Animating;
        } else {
            self.state.switched = u8::from(self.state.switched == 0);
            // Mode 2 publishes immediately; a manual switch waits for its CVD.
            self.publish_switch_pass_state();
        }
    }

    pub fn start_switch_camera(&mut self, from: Vec3) -> bool {
        let Some(target) = self.switch_camera_target else {
            return false;
        };
        self.state.switch_camera = Some(SwitchCamera {
            from,
            target,
            elapsed: 0.,
        });
        true
    }

    pub fn has_switch_camera(&self) -> bool {
        self.switch_camera_target.is_some()
    }

    pub fn step_switch_camera(&mut self, delta: f32) -> Option<(Vec3, bool)> {
        let camera = self.state.switch_camera.as_mut()?;
        camera.elapsed = (camera.elapsed + delta.max(0.)).min(5.);
        let weight = (1. - (camera.elapsed * 0.2 * std::f32::consts::PI).cos()) * 0.5;
        let rotation = Vec3::lerp(&camera.from, &camera.target, weight);
        let done = camera.elapsed >= 5.;
        if done {
            self.state.switch_camera = None;
        }
        Some((rotation, done))
    }

    fn publish_switch_pass_state(&mut self) {
        if self.switch_controls_pass_state {
            self.state.switch_pass_state = Some(self.state.switched != 0);
        }
    }

    pub fn animation_time(&self) -> Option<f32> {
        self.state.animation_time
    }

    pub fn pose_at_end(&self) -> bool {
        if let Some(action) = &self.state.action {
            return action.animation_complete;
        }
        self.state.remaining == 0 || (self.persistent_switch && self.state.switched != 0)
    }

    pub fn plate_requirement(&self) -> usize {
        self.target_height.max(0.) as usize
    }

    pub fn begin_plate(&mut self, player: String) {
        let action = self.state.action.as_mut().unwrap();
        action.player = Some(player);
        action.phase = ActionPhase::Approach;
        if self.kind == 33 && self.state.remaining != u8::MAX {
            self.state.remaining -= 1;
        }
    }

    pub fn finish_plate_approach(&mut self) {
        let action = self.state.action.as_mut().unwrap();
        if self.kind == 33 {
            action.phase = ActionPhase::Moving;
            action.origin = action.position;
            action.target = action.position;
            action.target.y -= 5.;
            action.elapsed = 0.;
            return;
        }
        action.player = None;
        action.phase = ActionPhase::Animating;
        self.state.animation_time = Some(0.);
    }

    pub fn action_locked(&self) -> bool {
        self.kind != 34
            && self.state.action.as_ref().is_some_and(|action| {
                matches!(
                    action.phase,
                    ActionPhase::Approach | ActionPhase::Animating | ActionPhase::Moving
                )
            })
    }

    /// Map this owned mechanism's live state onto native `0x42c1c0` `NodeWaitState`
    /// so world-encounter admission uses the verified wait predicate.
    pub fn node_wait_state(&self) -> crate::openpal3::combat::encounters::NodeWaitState {
        let (state, pending) = match self.kind as u8 {
            5 => {
                if let Some(transport) = self.transport() {
                    let state = match transport.phase {
                        TransportPhase::Start => 0,
                        TransportPhase::End => 3,
                        _ => 1,
                    };
                    let pending =
                        i32::from(transport.approach.is_some() || transport.exit.is_some());
                    (state, pending)
                } else {
                    (0, 0)
                }
            }
            22 => {
                let state = if self.state.motion.is_some() {
                    1
                } else if self.state.raised {
                    2
                } else {
                    0
                };
                let pending = i32::from(self.state.interaction.is_some());
                (state, pending)
            }
            26 => {
                let state = match self.state.chest.as_ref().map(|c| &c.phase) {
                    Some(ChestPhase::Closed) | None => 0,
                    Some(ChestPhase::Opened) => 1,
                    Some(_) => 2,
                };
                (state, 0)
            }
            36 => {
                let pending = i32::from(self.action_locked() || self.state.interaction.is_some());
                (0, pending)
            }
            _ => {
                let busy = self.action_locked()
                    || self.state.motion.is_some()
                    || self.state.animation_time.is_some()
                    || self.state.interaction.is_some()
                    || self
                        .pickup()
                        .is_some_and(|p| p.interaction.is_some() || p.waiting_for_script);
                (u8::from(busy), 0)
            }
        };
        crate::openpal3::combat::encounters::NodeWaitState {
            active: self.active,
            kind: self.kind,
            state,
            pending,
        }
    }

    pub fn action_sound(&self, variant: bool) -> &str {
        if !self.sound.is_empty() {
            return &self.sound;
        }
        match self.kind {
            19 => "Wg001",
            26 if variant => "wg011",
            26 => "wa004",
            41 => "wg011",
            29 if variant => "We026",
            _ => "Wg005",
        }
    }

    pub fn update_hazard(&mut self, delta_sec: f32, ground: Option<f32>) {
        if !self.active {
            return;
        }
        let Some(hazard) = &mut self.state.hazard else {
            return;
        };
        hazard.elapsed += delta_sec.max(0.);
        if self.mode == 0 {
            hazard.swing = hazard.elapsed.sin() * 24.;
        } else if self.state.switched != 0 {
            self.state.height =
                self.position.y + (hazard.elapsed.sin() + 1.) * self.amplitude * 0.5;
            if let Some(ground) = ground {
                self.state.height = self.state.height.max(ground);
            }
        }
    }

    pub fn hazard_damage(&self) -> Option<f32> {
        (self.active && self.kind == 28 && (self.mode != 1 || self.state.switched != 0))
            .then_some(if self.mode == 1 { 0.15 } else { 0.1 })
    }

    /// Returns whether the floor has settled when its one-shot link becomes due.
    pub fn poll_moving_floor_link(&mut self, delta_sec: f32) -> Option<bool> {
        let floor = self.state.moving_floor.as_mut()?;
        let wait = floor.link_wait.as_mut()?;
        if !self.active || delta_sec <= 0. {
            return None;
        }
        // PAL3A 43093c: a nonnegative delay runs from the preceding task's
        // start; a negative delay waits for that task to retire.
        if *wait < 0. {
            if floor.motion.is_some() {
                return None;
            }
        } else if *wait > delta_sec {
            *wait -= delta_sec;
            return None;
        }
        floor.link_wait = None;
        Some(floor.motion.is_none())
    }

    /// Returns true once when a mechanism completes, allowing its link/proc to run.
    pub fn update(&mut self, delta_sec: f32, animation_duration: f32) -> bool {
        let delta_sec = delta_sec.max(0.);
        if let (Some(config), Some(floor)) = (&self.moving_floor, &mut self.state.moving_floor) {
            if !self.active || delta_sec == 0. {
                return false;
            }
            if let Some(motion) = &mut floor.motion {
                self.state.height += motion.velocity * delta_sec;
                // Native 437f82 scales velocity per callback, not per second.
                motion.velocity += motion.velocity * config.acceleration;
                let displacement = self.state.height - motion.start;
                if displacement.abs() >= config.travel {
                    self.state.height = motion.start + config.travel.copysign(displacement);
                    floor.motion = None;
                    floor.busy = false;
                    if config.toggle_pass {
                        floor.passable = !floor.passable;
                    }
                    self.state.remaining = if self.state.remaining == u8::MAX {
                        u8::MAX
                    } else {
                        self.state.remaining.saturating_sub(1)
                    };
                    return floor.link_wait.is_none();
                }
            }
            return false;
        }
        if let Some(action) = &mut self.state.action {
            if !self.active {
                return false;
            }
            match action.phase {
                ActionPhase::Animating => {
                    let time = self.state.animation_time.get_or_insert(0.);
                    *time = (*time + delta_sec * 2.).min(animation_duration);
                    if *time >= animation_duration {
                        self.state.animation_time = None;
                        action.animation_complete = true;
                        if self.kind == 19 {
                            action.phase = ActionPhase::Complete;
                        } else {
                            action.phase = ActionPhase::Moving;
                            action.origin = action.position;
                            action.target = action.position;
                            action.target.y -= 7.;
                            action.elapsed = 0.;
                        }
                    }
                }
                ActionPhase::Moving => {
                    if let Some((_, rate)) = self.selector_motion {
                        // PAL3A 437134 retires on the tick after reaching the target.
                        if action.position.x == action.target.x
                            && action.position.y == action.target.y
                            && action.position.z == action.target.z
                        {
                            action.phase = ActionPhase::Idle;
                            self.state.switched = u8::from(self.state.switched == 0);
                            return true;
                        }
                        let step = |current: f32, target: f32, rate: f32| {
                            let step = rate.abs() * delta_sec;
                            if current < target {
                                (current + step).min(target)
                            } else {
                                (current - step).max(target)
                            }
                        };
                        action.position = Vec3::new(
                            step(action.position.x, action.target.x, rate.x),
                            step(action.position.y, action.target.y, rate.y),
                            step(action.position.z, action.target.z, rate.z),
                        );
                        self.state.height = action.position.y;
                        return false;
                    }
                    let duration = match self.kind {
                        29 => 2.5,
                        33 => 2.,
                        _ => 4.,
                    };
                    action.elapsed = (action.elapsed + delta_sec).min(duration);
                    let weight =
                        (1. - (std::f32::consts::PI * action.elapsed / duration).cos()) * 0.5;
                    action.position = Vec3::lerp(&action.origin, &action.target, weight);
                    self.state.height = action.position.y;
                    if action.elapsed >= duration {
                        action.position = action.target;
                        action.phase =
                            if self.kind == 29 || (self.kind == 33 && self.state.remaining == 0) {
                                ActionPhase::Complete
                            } else {
                                ActionPhase::Idle
                            };
                        if self.kind == 33 {
                            self.state.switched = u8::from(self.state.switched == 0);
                        }
                        return true;
                    }
                }
                _ => {}
            }
            return false;
        }
        if let Some(native) = &mut self.state.native {
            if !self.active {
                return false;
            }
            if let Some(target) = native.rotation_target {
                native.rotation = (native.rotation + delta_sec * 30.).min(target);
                if native.rotation >= target {
                    native.rotation_target = None;
                    return true;
                }
            }
            if let Some(movement) = &mut native.movement {
                let (height, complete) = movement.update(delta_sec);
                self.state.height = height;
                if complete {
                    native.movement = None;
                    native.completed = true;
                    native.active = false;
                    self.active = false;
                    return true;
                }
            }
            return false;
        }
        if let Some(time) = &mut self.state.animation_time {
            *time = (*time + delta_sec * 2.).min(animation_duration);
            if *time >= animation_duration {
                self.state.animation_time = None;
                self.publish_switch_pass_state();
                return true;
            }
        }
        if let Some(target) = self.state.motion {
            let step = delta_sec * 30.;
            // The original chooses direction from the phase, not the height.
            let arrived = if self.state.raised {
                self.state.height -= step;
                self.state.height <= target
            } else {
                self.state.height += step;
                self.state.height >= target
            };
            if arrived {
                self.state.height = target;
                self.state.raised = !self.state.raised;
                self.state.motion = None;
                if self.mode != 0 {
                    self.layer = u16::from(self.state.raised);
                    self.state.layer = Some(self.layer);
                }
                return true;
            }
        }
        false
    }

    pub fn completion_proc(&self) -> Option<u32> {
        ((matches!(self.kind, 22 | 23) && self.proc_id != 0)
            || ((self.kind == 27 || self.selector_motion.is_some() || self.moving_floor.is_some())
                && !matches!(self.proc_id, 0 | 0xffff)))
        .then_some(self.proc_id)
    }

    pub fn activation_proc(&self) -> Option<u32> {
        ((matches!(self.kind, 24 | 29 | 31 | 41) && self.proc_id != 0)
            || (matches!(self.kind, 0 | 17) && !matches!(self.proc_id, 0 | 0xffff)))
        .then_some(self.proc_id)
    }

    pub fn set_active(&mut self, active: bool) {
        self.active = active;
        if let Some(native) = &mut self.state.native {
            native.active = active;
        }
    }

    pub fn provides_floor(&self) -> bool {
        self.active
            && (self.kind == 5
                && self.transport().is_some_and(|s| {
                    matches!(s.phase, TransportPhase::Start | TransportPhase::End)
                })
                || self.kind == 22
                || matches!(self.kind, 29 | 33)
                || self.kind == 19
                    && self
                        .state
                        .action
                        .as_ref()
                        .is_some_and(|a| a.animation_complete)
                || self.kind == 34
                    && self
                        .state
                        .action
                        .as_ref()
                        .is_some_and(|a| a.phase == ActionPhase::Idle)
                || self.kind == 7
                    && self
                        .state
                        .native
                        .as_ref()
                        .is_some_and(|s| s.rotation_target.is_none()))
    }

    pub fn saved_state(&self) -> MechanismState {
        self.state.clone()
    }

    pub(super) fn saved_pal3a_object_status(&self) -> Option<u8> {
        match self.kind {
            26 => {
                let chest = self.state.chest.as_ref()?;
                Some(match chest.phase {
                    ChestPhase::Approach(_) => 2,
                    ChestPhase::Action { .. } => 3,
                    ChestPhase::Opening { .. } if chest.attempts < 3 => 4,
                    ChestPhase::Opened if chest.attempts < 3 => 1,
                    _ => 0,
                })
            }
            41 => Some(if self.pickup_claimed() { 2 } else { 0 }),
            _ => None,
        }
    }

    pub fn path(&self) -> Option<&Polyline> {
        self.path.as_ref()
    }

    pub fn mode(&self) -> i32 {
        self.mode
    }

    pub fn claim_pickup(&mut self) -> bool {
        let Some(pickup) = self
            .state
            .platform
            .as_mut()
            .and_then(|state| state.pickup.as_mut())
        else {
            return false;
        };
        if pickup.claimed {
            return false;
        }
        pickup.claimed = true;
        pickup.interaction = None;
        pickup.waiting_for_script = false;
        self.active = false;
        true
    }

    pub(super) fn mouse_searchable(&self) -> bool {
        self.kind == 24 && self.active && self.mode == 1 && !self.pickup_claimed()
    }

    pub fn pickup_claimed(&self) -> bool {
        self.state
            .platform
            .as_ref()
            .and_then(|state| state.pickup.as_ref())
            .is_some_and(|p| p.claimed)
    }

    pub fn set_transport_switch(&mut self, switched: u8) {
        self.state.switched = switched;
        if switched == 0 {
            return;
        }
        let Some(path) = &self.path else {
            return;
        };
        let Some(state) = self
            .state
            .platform
            .as_mut()
            .and_then(|state| state.transport.as_mut())
        else {
            return;
        };
        state.rider = None;
        state.approach = None;
        state.exit = None;
        match state.phase {
            TransportPhase::Start => {
                state.distance = 0.;
                state.phase = TransportPhase::Outbound;
            }
            _ => {
                state.distance = path.total();
                state.phase = TransportPhase::Return;
            }
        }
    }

    pub fn pickup(&self) -> Option<&PickupState> {
        self.state.platform.as_ref()?.pickup.as_ref()
    }

    pub fn pickup_mut(&mut self) -> Option<&mut PickupState> {
        self.state.platform.as_mut()?.pickup.as_mut()
    }

    pub fn transport(&self) -> Option<&TransportState> {
        self.state.platform.as_ref()?.transport.as_ref()
    }

    pub fn take_transport(&mut self) -> Option<TransportState> {
        self.state.platform.as_mut()?.transport.take()
    }

    pub fn put_transport(&mut self, state: TransportState) {
        if let Some(platform) = &mut self.state.platform {
            platform.transport = Some(state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pal3a_chest_uses_native_role_color_thresholds_and_separate_outcomes() {
        let mut chest = ChestState {
            attempts: 0,
            phase: ChestPhase::Closed,
        };
        assert_eq!(pal3a_chest_category(0, 0), 2);
        assert_eq!(pal3a_chest_category(0, 1), 0);
        assert_eq!(pal3a_chest_category(4, 1), 2);
        let mut draws = std::collections::VecDeque::from([27, 511]);
        assert_eq!(
            chest.try_open_pal3a(0, 0, &mut || draws.pop_front().unwrap()),
            (false, 2)
        );
        assert_eq!(chest.attempts, 3);
        assert!(draws.is_empty());
        let mut draws = std::collections::VecDeque::from([38, 512]);
        assert_eq!(
            chest.try_open_pal3a(0, 0, &mut || draws.pop_front().unwrap()),
            (false, 1)
        );
        assert_eq!(chest.attempts, 0);
        let mut draws = std::collections::VecDeque::from([0]);
        assert_eq!(
            chest.try_open_pal3a(0, 1, &mut || draws.pop_front().unwrap()),
            (true, 0)
        );
        assert!(draws.is_empty());
        let mut draws = std::collections::VecDeque::from([0, 716]);
        assert_eq!(
            chest.try_open_pal3a(0, 2, &mut || draws.pop_front().unwrap()),
            (true, 0)
        );
        assert!(draws.is_empty());
        let mut draws = std::collections::VecDeque::from([0, 717, 101]);
        assert_eq!(
            chest.try_open_pal3a(0, 2, &mut || draws.pop_front().unwrap()),
            (false, 0)
        );
        assert_eq!(chest.attempts, 3);
    }

    #[test]
    fn pal3a_chest_exp_chance_and_percent_follow_native_role_category() {
        let chest = ChestState {
            attempts: 0,
            phase: ChestPhase::Closed,
        };
        let mut draws = std::collections::VecDeque::from([20]);
        assert_eq!(
            chest.pal3a_exp_percent(0, 1, &mut || draws.pop_front().unwrap()),
            (10, Some(2))
        );
        assert!(draws.is_empty());
        let mut draws = std::collections::VecDeque::from([0, 409]);
        assert_eq!(
            chest.pal3a_exp_percent(0, 0, &mut || draws.pop_front().unwrap()),
            (0, None)
        );
        assert!(draws.is_empty());
        let mut draws = std::collections::VecDeque::from([0, 409]);
        assert_eq!(
            chest.pal3a_exp_percent(4, 1, &mut || draws.pop_front().unwrap()),
            (3, Some(0))
        );
        assert!(draws.is_empty());
    }

    fn mechanism(kind: u16) -> Mechanism {
        Mechanism {
            id: 8,
            kind,
            active: true,
            layer: 0,
            position: radiance::math::Vec3::new(0., 10., 0.),
            state: MechanismState {
                pal3a_saved_object_status: None,
                remaining: 1,
                switched: 0,
                height: 10.,
                raised: false,
                motion: None,
                animation_time: None,
                switch_pass_state: None,
                native: None,
                layer: Some(0),
                platform: None,
                interaction: None,
                action: None,
                hazard: None,
                chest: None,
                moving_floor: None,
                switch_camera: None,
            },
            target: 3,
            proc_id: 500,
            mode: 1,
            persistent_switch: true,
            switch_controls_pass_state: false,
            switch_camera_target: None,
            selector_motion: None,
            moving_floor: None,
            target_height: 40.,
            path: None,
            rotation: 0.,
            amplitude: 0.,
            sound: String::new(),
        }
    }

    #[test]
    fn moving_floor_dispatches_link_during_motion_and_reverses_at_settlement() {
        let mut floor = mechanism(49);
        floor.state.remaining = u8::MAX;
        floor.state.moving_floor = Some(MovingFloorState {
            phase: 0,
            passable: false,
            busy: false,
            motion: None,
            link_wait: None,
        });
        floor.moving_floor = Some(MovingFloorConfig {
            velocity: -10.,
            acceleration: 0.2,
            travel: 6.,
            link_delay: 0.5,
            toggle_pass: true,
            initial_pass: false,
        });
        assert_eq!(floor.activate(true), Activation::Started);
        assert!(!floor.update(0.25, 0.));
        assert_eq!(floor.poll_moving_floor_link(0.25), None);
        assert_eq!(floor.state.height, 7.5);
        assert_eq!(floor.activate(true), Activation::Ignored);
        assert!(!floor.update(0.25, 0.));
        assert_eq!(floor.poll_moving_floor_link(0.25), Some(false));
        assert_eq!(floor.state.height, 4.5);
        assert!(floor.update(0.25, 0.));
        assert_eq!(floor.poll_moving_floor_link(0.25), None);
        assert_eq!(floor.state.height, 4.);
        assert!(floor.state.moving_floor.as_ref().unwrap().passable);

        assert_eq!(floor.activate(true), Activation::Started);
        for _ in 0..3 {
            floor.update(0.25, 0.);
            floor.poll_moving_floor_link(0.25);
        }
        assert_eq!(floor.state.height, 10.);
        assert!(!floor.state.moving_floor.as_ref().unwrap().passable);
    }

    #[test]
    fn switch_script_mode_defers_toggle_until_explicit_trigger() {
        let mut switch = mechanism(23);
        switch.mode = 2;
        assert_eq!(switch.activate(false), Activation::Script(500));
        assert_eq!(switch.state.remaining, 1);
        assert_eq!(switch.state.switched, 0);
        assert_eq!(switch.activate(true), Activation::Started);
        assert_eq!(switch.state.switched, 1);
        assert_eq!(switch.state.remaining, 0);
        assert!(!switch.update(0.2, 1.));
        assert!(switch.update(0.3, 1.));
        assert!(!switch.update(1., 1.));
        assert_eq!(switch.activate(true), Activation::Ignored);
    }

    #[test]
    fn unlimited_switch_rejects_reentry_but_can_toggle_again() {
        let mut switch = mechanism(23);
        switch.state.remaining = 255;
        switch.mode = 1;
        assert_eq!(switch.activate(false), Activation::Ignored);
        assert_eq!(switch.activate(true), Activation::Started);
        assert_eq!(switch.activate(true), Activation::Ignored);
        assert_eq!(switch.state.switched, 1);
        assert!(switch.update(1., 1.));
        assert_eq!(switch.activate(true), Activation::Started);
        assert_eq!(switch.state.switched, 0);
        assert_eq!(switch.state.remaining, 255);
    }

    #[test]
    fn inactive_platform_accepts_script_and_moves_at_native_speed() {
        let mut platform = mechanism(22);
        platform.active = false;
        platform.state.remaining = 255;
        assert_eq!(platform.activate(false), Activation::Ignored);
        assert_eq!(platform.activate(true), Activation::Started);
        assert!(!platform.update(0.5, 0.));
        assert_eq!(platform.state.height, 25.);
        assert!(platform.update(1., 0.));
        assert_eq!(platform.state.height, 40.);
        assert_eq!(platform.activate(true), Activation::Started);
        assert!(platform.update(2., 0.));
        assert_eq!(platform.state.height, 10.);
    }

    #[test]
    fn restored_motion_completes_once_and_retains_nonpersistent_switch_flag() {
        let mut platform = mechanism(22);
        platform.activate(true);
        platform.update(0.5, 0.);
        let mut restored = mechanism(22);
        restored.restore(&platform.saved_state(), GameType::PAL3);
        assert!(restored.update(0.5, 0.));
        assert!(!restored.update(1., 0.));
        assert!(restored.state.raised);

        let mut switch = mechanism(23);
        switch.persistent_switch = false;
        switch.state.remaining = 255;
        switch.activate(true);
        switch.update(1., 1.);
        let mut restored = mechanism(23);
        restored.persistent_switch = false;
        restored.restore(&switch.saved_state(), GameType::PAL3);
        assert_eq!(restored.state.switched, 1);
        assert!(!restored.pose_at_end());
    }

    fn native_mechanism(kind: u16) -> Mechanism {
        let mut mechanism = mechanism(kind);
        mechanism.state.native = Some(NativeState {
            active: true,
            rotation: 180.,
            rotation_target: None,
            movement: None,
            completed: false,
        });
        mechanism
    }

    #[test]
    fn mechanism_node_wait_state_matches_active_blocking_phases() {
        let mut platform = mechanism(22);
        assert!(platform.node_wait_state().complete());
        platform.state.motion = Some(1.0);
        assert!(!platform.node_wait_state().complete());
        platform.set_active(false);
        assert!(platform.node_wait_state().complete());
        platform.set_active(true);
        platform.state.motion = None;
        platform.state.raised = true;
        assert!(platform.node_wait_state().complete());

        let mut chest = mechanism(26);
        chest.state.chest = Some(ChestState {
            attempts: 0,
            phase: ChestPhase::Closed,
        });
        assert!(chest.node_wait_state().complete());
        chest.state.chest.as_mut().unwrap().phase = ChestPhase::Opening {
            role: 0,
            elapsed: 0.2,
        };
        assert!(!chest.node_wait_state().complete());
        chest.state.chest.as_mut().unwrap().phase = ChestPhase::Opened;
        assert!(chest.node_wait_state().complete());
    }

    #[test]
    fn plate_model_animation_is_blocking_and_inactive_actions_do_not_advance() {
        let mut plate = mechanism(29);
        plate.state.action = Some(MechanismAction {
            phase: ActionPhase::Idle,
            player: None,
            position: plate.position,
            origin: plate.position,
            target: plate.position,
            elapsed: 0.,
            animation_complete: false,
        });
        assert_eq!(plate.activate(true), Activation::Ignored);
        assert_eq!(plate.activate(false), Activation::Interact);
        plate.begin_plate("ROLE_0".into());
        plate.finish_plate_approach();
        plate.set_active(false);
        assert!(!plate.update(10., 2.));
        assert_eq!(plate.animation_time(), Some(0.));
        plate.set_active(true);
        assert!(!plate.update(0.5, 2.));
        assert_eq!(plate.state.height, 10.);
        assert_eq!(plate.animation_time(), Some(1.));
        assert!(!plate.update(0.5, 2.));
        assert_eq!(plate.state.height, 10.);
        assert!(!plate.update(1.25, 2.));
        assert!((plate.state.height - 6.5).abs() < 0.0001);
        assert!(plate.update(1.25, 2.));
        assert_eq!(plate.state.height, 3.);
        assert!(!plate.action_locked());
        assert_eq!(plate.activate(false), Activation::Ignored);
        assert_eq!(plate.state.remaining, 1);
    }

    #[test]
    fn quarter_turn_uses_native_speed_and_only_consumes_accepted_events() {
        for kind in [7, 8] {
            let mut rotating = native_mechanism(kind);
            assert_eq!(rotating.activate(false), Activation::Ignored);
            assert_eq!(rotating.activate(true), Activation::Started);
            assert_eq!(rotating.state.remaining, 0);
            assert_eq!(rotating.state.switched, 0);
            assert_eq!(rotating.activate(true), Activation::Ignored);
            assert!(!rotating.update(1., 0.));
            assert_eq!(rotating.state.native.as_ref().unwrap().rotation, 210.);
            assert!(rotating.update(5., 0.));
            assert_eq!(rotating.state.native.as_ref().unwrap().rotation, 270.);
            assert!(!rotating.update(5., 0.));
        }
    }

    #[test]
    fn unlimited_quarter_turn_restores_inflight_target_and_respects_object_active() {
        let mut rotating = native_mechanism(7);
        rotating.state.remaining = 255;
        rotating.activate(true);
        rotating.update(1., 0.);
        let mut restored = native_mechanism(7);
        restored.restore(&rotating.saved_state(), GameType::PAL3);
        restored.set_active(false);
        assert!(!restored.update(10., 0.));
        assert_eq!(restored.state.native.as_ref().unwrap().rotation, 210.);
        restored.set_active(true);
        assert!(restored.update(2., 0.));
        assert!(restored.provides_floor());
        assert_eq!(restored.activate(true), Activation::Started);
        assert!(!restored.provides_floor());
        assert!(restored.update(3., 0.));
        assert_eq!(restored.state.native.as_ref().unwrap().rotation, 360.);
        assert_eq!(restored.state.remaining, 255);
    }

    #[test]
    fn gate_eases_to_absolute_height_then_deactivates_without_toggling_or_spending() {
        let mut gate = native_mechanism(31);
        assert_eq!(gate.activate(true), Activation::Started);
        assert_eq!(gate.activation_proc(), Some(500));
        assert_eq!(gate.completion_proc(), None);
        assert_eq!(gate.state.remaining, 1);
        let duration = (40. - 10.) * 0.25;
        assert!(!gate.update(duration * 0.25, 0.));
        let expected = 10. + 30. * (1. - std::f32::consts::FRAC_1_SQRT_2) * 0.5;
        assert!((gate.state.height - expected).abs() < 0.0001);
        assert!(gate.update(duration, 0.));
        assert_eq!(gate.state.height, 40.);
        assert_eq!(gate.state.switched, 0);
        assert!(!gate.active);
        assert_eq!(gate.activate(true), Activation::Ignored);
        assert!(!gate.update(10., 0.));

        let mut gate = native_mechanism(31);
        gate.target_height = 10.;
        gate.activate(true);
        assert!(gate.update(0., 0.));
        assert_eq!(gate.state.height, 10.);
    }
}
