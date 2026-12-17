use std::cmp::Ordering;

use super::{CombatRng, lifecycle::BattleReturn, particle_runtime::X87, timeline::Opening};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EncounterApproach {
    Normal,
    PartyBehind,
    EnemiesBehind,
}

impl EncounterApproach {
    pub(super) fn roll(self, rng: &mut CombatRng) -> Opening {
        if self == Self::Normal || rng.next_u15() % 1024 >= 512 {
            return Opening::Normal;
        }
        match self {
            Self::Normal => Opening::Normal,
            Self::PartyBehind => Opening::PartyReady,
            Self::EnemiesBehind => Opening::EnemiesReady,
        }
    }
}

/// Supplied native actor+278 state, separate from actor+90's contact enable.
/// Live role/scene ownership and saved-role binding remain separate.
#[derive(Debug, Clone, Copy)]
pub struct EncounterOwnerState {
    pub presence: u32,
}

impl EncounterOwnerState {
    /// Native 411f60 skips the whole actor tick when presence is zero.
    pub fn approach(self, contact: EncounterContact) -> Option<EncounterApproach> {
        (self.presence != 0).then(|| contact.approach()).flatten()
    }

    /// Native 405b06 applies this only to the captured non-null encounter owner.
    pub fn apply_return(&mut self, action: BattleReturn) {
        if matches!(action, BattleReturn::ContinueStory { .. }) {
            self.presence = 0;
        }
    }
}

/// Native 0x42c1c0 snapshot; state/pending are raw object+50/+368 values.
/// Mapping owned mechanism playback/tasks to these fields remains separate.
#[derive(Debug, Clone, Copy)]
pub struct NodeWaitState {
    pub active: bool,
    pub kind: u16,
    pub state: u8,
    pub pending: i32,
}

impl NodeWaitState {
    pub fn complete(self) -> bool {
        if !self.active {
            return true;
        }
        match self.kind as u8 {
            5 => self.pending == 0 && matches!(self.state, 0 | 3),
            22 => self.pending == 0 && matches!(self.state, 0 | 2),
            26 => matches!(self.state, 0 | 1),
            36 => self.pending == 0,
            _ => self.pending == 0 && self.state == 0,
        }
    }
}

/// Native PAL3 encounter wait-owner registry (`53d1a0` append, `53d1d0` node-only clear,
/// `53d1e0` explicit prune preserving order & duplicates, `53d2d0` non-pruning count read).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EncounterWaitRegistry {
    node_waits: Vec<u16>,
    script_waits: Vec<crate::scripting::sce::vm::ScriptInstanceId>,
}

impl EncounterWaitRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Native `53d1a0` node append (non-deduplicating).
    pub fn add_node(&mut self, node_id: u16) {
        self.node_waits.push(node_id);
    }

    /// Native `53d1a0` script append (non-deduplicating).
    pub fn add_script(&mut self, instance_id: crate::scripting::sce::vm::ScriptInstanceId) {
        self.script_waits.push(instance_id);
    }

    /// Native `53d1d0`: clears the node wait list ONLY; script waits persist until explicit prune.
    pub fn clear_nodes(&mut self) {
        self.node_waits.clear();
    }

    /// Native `53d1e0`: prunes absent script handles first, then completed nodes (`42c1c0`),
    /// preserving survivor order and duplicates.
    pub fn prune<FS, FN>(&mut self, mut is_script_alive: FS, mut node_state: FN)
    where
        FS: FnMut(crate::scripting::sce::vm::ScriptInstanceId) -> bool,
        FN: FnMut(u16) -> Option<NodeWaitState>,
    {
        self.script_waits.retain(|id| is_script_alive(*id));
        self.node_waits
            .retain(|node_id| node_state(*node_id).is_some_and(|state| !state.complete()));
    }

    /// Native `53d2d0`: reads `[node_waits, script_waits]` counts without implicit pruning.
    pub fn blocking_counts(&self) -> [i32; 2] {
        [self.node_waits.len() as i32, self.script_waits.len() as i32]
    }

    pub fn is_idle(&self) -> bool {
        self.node_waits.is_empty() && self.script_waits.is_empty()
    }

    pub fn node_waits(&self) -> &[u16] {
        &self.node_waits
    }

    pub fn script_waits(&self) -> &[crate::scripting::sce::vm::ScriptInstanceId] {
        &self.script_waits
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ContactActor {
    pub position: [f32; 3],
    pub forward: [f32; 3],
    pub radius: f32,
    /// Native actor+a4 navigation/logical height, not visual position.y.
    pub logical_height: f32,
}

impl ContactActor {
    fn valid(self) -> bool {
        self.position.into_iter().all(f32::is_finite)
            && self.forward.into_iter().all(f32::is_finite)
            && self.radius.is_finite()
            && self.radius >= 0.0
            && self.logical_height.is_finite()
    }
}

/// Native 4178a0 acquisition inputs. Visibility is queried only after the
/// distance/facing gates; it is separate from encounter contact admission.
#[derive(Debug, Clone, Copy)]
pub struct MonsterAcquisition {
    pub position: [f32; 3],
    pub forward: [f32; 3],
    pub target: Option<[f32; 3]>,
    pub same_layer: bool,
    pub disabled: bool,
    pub home: [f32; 2],
    pub return_radius: f32,
    pub sight_radius: f32,
}

impl MonsterAcquisition {
    pub fn acquired(self, visible: impl FnOnce() -> bool) -> bool {
        let Some(target) = self.target else {
            return false;
        };
        if self.disabled
            || !self.same_layer
            || !self.position.into_iter().all(f32::is_finite)
            || !self.forward.into_iter().all(f32::is_finite)
            || !self.home.into_iter().all(f32::is_finite)
            || !self.return_radius.is_finite()
            || self.return_radius < 0.
            || !self.sight_radius.is_finite()
            || self.sight_radius < 0.
        {
            return false;
        }
        let Some(home_delta) = delta(target, [self.home[0], 0., self.home[1]]) else {
            return false;
        };
        let home_limit =
            X87::from(f64::from(self.return_radius)).multiply(X87::from(f64::from(0.8_f32)));
        if length(home_delta).compare(home_limit) == Ordering::Greater {
            return false;
        }
        let Some(difference) = delta(target, self.position) else {
            return false;
        };
        let distance = length(difference).store_f32();
        if distance < 120. {
            return true;
        }
        if distance >= self.sight_radius {
            return false;
        }
        let products: [X87; 3] = std::array::from_fn(|axis| {
            let direction = X87::from(f64::from(difference[axis]))
                .divide(X87::from(f64::from(distance)))
                .unwrap()
                .store_f32();
            X87::from(f64::from(direction)).multiply(X87::from(f64::from(self.forward[axis])))
        });
        products[1]
            .add(products[2])
            .add(products[0])
            .compare(X87::from(f64::from(0.7_f32)))
            == Ordering::Greater
            && visible()
    }
}

/// Contact-stage inputs to native 0x417420, after its AI/movement update.
/// Gates retain native values, including the signed, nested RoleInput counter;
/// node/script wait-list bindings and the natural FPU profile remain unresolved.
/// Arithmetic matches CW037f.
#[derive(Debug, Clone, Copy)]
pub struct EncounterContact {
    pub enemy: ContactActor,
    pub player: Option<ContactActor>,
    pub enemy_enabled: bool,
    pub role_input_counter: i32,
    pub player_action: i32,
    pub game_mode: i32,
    /// Tracked SCN-node waits, then tracked registered-script instances.
    pub blocking_counts: [i32; 2],
}

impl EncounterContact {
    pub fn approach(self) -> Option<EncounterApproach> {
        let player = self.player?;
        if !self.enemy_enabled
            || self.role_input_counter <= 0
            || self.player_action == 4
            || self.game_mode != 2
            || self.blocking_counts.into_iter().any(|count| count > 0)
            || !self.enemy.valid()
            || !player.valid()
        {
            return None;
        }
        let height = X87::from(f64::from(self.enemy.logical_height))
            .add(X87::from(f64::from(player.logical_height)).negate());
        if height.compare(X87::from(-24.0)) != Ordering::Greater
            || height.compare(X87::from(24.0)) != Ordering::Less
        {
            return None;
        }
        let distance = length(delta(self.enemy.position, player.position)?);
        let radii =
            X87::from(f64::from(self.enemy.radius)).add(X87::from(f64::from(player.radius)));
        if distance.compare(radii) != Ordering::Less {
            return None;
        }
        if distance.store_f32() < 12.0 {
            return Some(EncounterApproach::Normal);
        }
        Some(
            match (
                facing(player, self.enemy.position)?,
                facing(self.enemy, player.position)?,
            ) {
                (true, false) => EncounterApproach::PartyBehind,
                (false, true) => EncounterApproach::EnemiesBehind,
                _ => EncounterApproach::Normal,
            },
        )
    }
}

fn delta(target: [f32; 3], origin: [f32; 3]) -> Option<[f32; 3]> {
    let delta = std::array::from_fn(|axis| {
        X87::from(f64::from(target[axis]))
            .add(X87::from(f64::from(origin[axis])).negate())
            .store_f32()
    });
    delta.into_iter().all(f32::is_finite).then_some(delta)
}

fn length(delta: [f32; 3]) -> X87 {
    let squared = delta.map(|value| {
        let value = X87::from(f64::from(value));
        value.multiply(value)
    });
    squared[0].add(squared[1]).add(squared[2]).sqrt().unwrap()
}

fn facing(actor: ContactActor, target: [f32; 3]) -> Option<bool> {
    let delta = delta(target, actor.position)?;
    let distance = length(delta);
    if distance.compare(X87::from(500.0)) == Ordering::Greater {
        return Some(false);
    }
    let stored = distance.store_f32();
    if stored < 1.0 {
        return Some(true);
    }
    let products: [X87; 3] = std::array::from_fn(|axis| {
        X87::from(f64::from(delta[axis]))
            .divide(X87::from(f64::from(stored)))
            .unwrap()
            .multiply(X87::from(f64::from(actor.forward[axis])))
    });
    Some(
        products[2]
            .add(products[1])
            .add(products[0])
            .compare(X87::from(0.0))
            == Ordering::Greater,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    fn acquisition(target: [f32; 3]) -> MonsterAcquisition {
        MonsterAcquisition {
            position: [0.; 3],
            forward: [0., 0., 1.],
            target: Some(target),
            same_layer: true,
            disabled: false,
            home: [0.; 2],
            return_radius: 1000.,
            sight_radius: 200.,
        }
    }

    #[test]
    fn monster_acquisition_near_bypass_still_requires_player_layer_and_home_range() {
        let near = acquisition([0., 0., 119.]);
        assert!(near.acquired(|| panic!("near acquisition must not query visibility")));
        assert!(
            !MonsterAcquisition {
                disabled: true,
                ..near
            }
            .acquired(|| true)
        );
        assert!(
            !MonsterAcquisition {
                target: None,
                ..near
            }
            .acquired(|| true)
        );
        assert!(
            !MonsterAcquisition {
                same_layer: false,
                ..near
            }
            .acquired(|| true)
        );
        assert!(
            !MonsterAcquisition {
                home: [500., 0.],
                return_radius: 100.,
                ..near
            }
            .acquired(|| true)
        );
        assert!(
            !MonsterAcquisition {
                position: [0., 100., 0.],
                target: Some([0., 100., 0.]),
                return_radius: 100.,
                ..near
            }
            .acquired(|| true)
        );
    }

    #[test]
    fn monster_acquisition_far_requires_strict_sight_facing_and_visibility() {
        let far = acquisition([0., 0., 120.]);
        assert!(far.acquired(|| true));
        assert!(!far.acquired(|| false));
        assert!(!acquisition([0., 0., 200.]).acquired(|| true));
        assert!(
            !MonsterAcquisition {
                forward: [0., 0., 0.7],
                ..far
            }
            .acquired(|| panic!("threshold equality must not query visibility"))
        );
        assert!(
            MonsterAcquisition {
                forward: [0., 0., f32::from_bits(0.7_f32.to_bits() + 1)],
                ..far
            }
            .acquired(|| true)
        );
    }

    #[derive(Deserialize)]
    struct NativeAcquisitionCase {
        position: [f32; 3],
        target: [f32; 3],
        forward: [f32; 3],
        home: [f32; 2],
        return_radius: f32,
        sight_radius: f32,
        layer: i32,
        player_layer: i32,
        disabled: bool,
        present: bool,
        visible: bool,
        acquired: bool,
        line_checks: Vec<[i32; 5]>,
    }

    #[test]
    #[ignore = "requires PAL3_MONSTER_ACQUISITION_ORACLE from local original 4178a0"]
    fn original_monster_acquisition_gates_and_visibility_order_match() {
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<NativeAcquisitionCase>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MONSTER_ACQUISITION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.into_iter().enumerate() {
            let input = MonsterAcquisition {
                position: case.position,
                forward: case.forward,
                target: case.present.then_some(case.target),
                same_layer: case.layer == case.player_layer,
                disabled: case.disabled,
                home: case.home,
                return_radius: case.return_radius,
                sight_radius: case.sight_radius,
            };
            let mut queried = false;
            assert_eq!(
                input.acquired(|| {
                    queried = true;
                    case.visible
                }),
                case.acquired,
                "acquisition {index}: {input:?}"
            );
            assert_eq!(
                queried,
                !case.line_checks.is_empty(),
                "visibility order {index}"
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_MONSTER_VISIBILITY_ORACLE from original acquisition/grid predicates"]
    fn original_monster_acquisition_with_obstacle_visibility_matches() {
        use crate::openpal3::scene::{ScriptPathCell, ScriptPathObject, script_line_visible};
        #[derive(Deserialize)]
        struct Object {
            active: bool,
            kind: u8,
            pass_state: bool,
            substate: u32,
        }
        #[derive(Deserialize)]
        struct Case {
            #[serde(flatten)]
            acquisition: NativeAcquisitionCase,
            object: Object,
            origin: [f32; 3],
            width: i32,
            height: i32,
            occupied: [i32; 2],
            clearance: u8,
            queries: Vec<[i32; 2]>,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MONSTER_VISIBILITY_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.into_iter().enumerate() {
            let native = case.acquisition;
            let input = MonsterAcquisition {
                position: native.position,
                forward: native.forward,
                target: native.present.then_some(native.target),
                same_layer: native.layer == native.player_layer,
                disabled: native.disabled,
                home: native.home,
                return_radius: native.return_radius,
                sight_radius: native.sight_radius,
            };
            let object = ScriptPathObject {
                active: case.object.active,
                kind: case.object.kind,
                pass_state: case.object.pass_state,
                substate: case.object.substate,
            };
            let cell = |point: [f32; 3]| {
                (
                    (f64::from(point[0]) - f64::from(case.origin[0])) / 12.,
                    (f64::from(point[2]) - f64::from(case.origin[2])) / 12.,
                )
            };
            let start = cell(native.position);
            let end = cell(native.target);
            let start = (start.0 as i32, start.1 as i32);
            let end = (end.0 as i32, end.1 as i32);
            let mut queries = vec![];
            let mut lines = vec![];
            let acquired = input.acquired(|| {
                lines.push([native.layer, start.0, start.1, end.0, end.1]);
                script_line_visible(start, end, |(x, z)| {
                    queries.push([x, z]);
                    if x < 0 || z < 0 || x >= case.width || z >= case.height {
                        return None;
                    }
                    let occupied = [x, z] == case.occupied;
                    Some(ScriptPathCell::from_object(
                        if occupied { case.clearance } else { 2 },
                        occupied.then_some(object),
                    ))
                })
            });
            assert_eq!(acquired, native.acquired, "obstacle acquisition {index}");
            assert_eq!(lines, native.line_checks, "acquisition line query {index}");
            assert_eq!(queries, case.queries, "acquisition cell queries {index}");
        }
    }

    #[test]
    fn node_waits_distinguish_inactive_chest_and_pending_only_completion() {
        let mut node = NodeWaitState {
            active: false,
            kind: 5,
            state: 7,
            pending: -1,
        };
        assert!(node.complete());
        node.active = true;
        assert!(!node.complete());
        node.kind = 26;
        node.state = 1;
        assert!(node.complete());
        node.kind = 36;
        assert!(!node.complete());
        node.pending = 0;
        node.state = 7;
        assert!(node.complete());
    }

    #[test]
    #[ignore = "requires PAL3_ENCOUNTER_BLOCKERS_ORACLE"]
    fn original_node_wait_completion_states_match() {
        #[derive(Deserialize)]
        struct Case {
            kind: u16,
            active: bool,
            animation: u8,
            pending: i32,
            complete: bool,
        }
        #[derive(Deserialize)]
        struct Oracle {
            completion: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ENCOUNTER_BLOCKERS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.completion.is_empty());
        for (index, case) in oracle.completion.iter().enumerate() {
            let node = NodeWaitState {
                active: case.active,
                kind: case.kind,
                state: case.animation,
                pending: case.pending,
            };
            assert_eq!(node.complete(), case.complete, "node wait {index}");
        }
    }

    fn actor(position: [f32; 3], forward: [f32; 3]) -> ContactActor {
        ContactActor {
            position,
            forward,
            radius: 30.0,
            logical_height: 0.0,
        }
    }

    fn contact() -> EncounterContact {
        EncounterContact {
            enemy: actor([0.0, 0.0, 30.0], [0.0, 0.0, 1.0]),
            player: Some(actor([0.0; 3], [0.0, 0.0, 1.0])),
            enemy_enabled: true,
            role_input_counter: 1,
            player_action: 0,
            game_mode: 2,
            blocking_counts: [0; 2],
        }
    }

    #[test]
    fn encounter_owner_stays_present_until_settlement_succeeds() {
        use super::super::lifecycle::{BattleOutcome, StoryBattleLifecycle};

        let mut lifecycle = StoryBattleLifecycle::default();
        let mut owner = EncounterOwnerState { presence: 1 };
        let other = EncounterOwnerState { presence: 1 };
        let id = lifecycle.request([7301, 0, 0, 0, 0, 0], true).unwrap();
        lifecycle.begin(id).unwrap();
        lifecycle
            .finish_presentation(id, BattleOutcome::Victory)
            .unwrap();
        assert!(lifecycle.settle(id, || Err("not committed")).is_err());
        assert!(owner.approach(contact()).is_some());
        let action = lifecycle.settle(id, || Ok::<_, ()>(())).unwrap();
        owner.apply_return(action);
        assert!(owner.approach(contact()).is_none());
        assert!(other.approach(contact()).is_some());
        assert_eq!(lifecycle.take_return(id).unwrap(), Some(action));
        assert!(lifecycle.settle(id, || Ok::<_, ()>(())).is_err());
        assert!(owner.approach(contact()).is_none());
    }

    #[test]
    #[ignore = "requires PAL3_ENCOUNTER_RETURN_ORACLE from local original world-return execution"]
    fn original_encounter_return_presence_and_subsequent_ticks_match() {
        use super::super::lifecycle::{BattleOutcome, BattleSettings, StoryBattleLifecycle};

        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ENCOUNTER_RETURN_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for (index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let mut owners = [EncounterOwnerState {
                presence: case["presence"].as_u64().unwrap() as u32,
            }; 3];
            assert_eq!(
                owners[0].approach(contact()).is_some(),
                case["before_tick"]["requests"].as_u64().unwrap() != 0,
                "before return {index}"
            );
            let mut lifecycle = StoryBattleLifecycle::default();
            lifecycle
                .configure(BattleSettings {
                    game_over_enabled: case["game_over_enabled"].as_bool().unwrap(),
                    ..Default::default()
                })
                .unwrap();
            let id = lifecycle.request([7301, 0, 0, 0, 0, 0], true).unwrap();
            lifecycle.begin(id).unwrap();
            let outcome = match case["result"].as_u64().unwrap() {
                2 => BattleOutcome::Victory,
                3 => BattleOutcome::Defeat,
                4 => BattleOutcome::Other,
                _ => panic!("Unverified battle result"),
            };
            lifecycle.finish_presentation(id, outcome).unwrap();
            let action = lifecycle.settle(id, || Ok::<_, ()>(())).unwrap();
            assert_eq!(
                action == BattleReturn::GameOver,
                case["game_over"].as_bool().unwrap(),
                "return action {index}"
            );
            assert_eq!(lifecycle.last_result(), case["victory"].as_bool().unwrap());
            match case["owner_kind"].as_str().unwrap() {
                "enemy" => owners[0].apply_return(action),
                "other" => owners[2].apply_return(action),
                "none" => {}
                _ => panic!("Unknown supplied owner"),
            }
            for (slot, owner) in owners.into_iter().enumerate() {
                assert_eq!(
                    u64::from(owner.presence),
                    case["after"][slot].as_u64().unwrap(),
                    "owner {slot}, case {index}"
                );
                assert_eq!(
                    u64::from(owner.presence as u8),
                    case["saved_presence"][slot].as_u64().unwrap(),
                    "saved presence {slot}, case {index}"
                );
                assert_eq!(
                    owner.presence != 0,
                    case["draw_admitted"][slot].as_bool().unwrap(),
                    "draw admission {slot}, case {index}"
                );
            }
            for tick in case["after_ticks"].as_array().unwrap() {
                assert_eq!(
                    owners[0].approach(contact()).is_some(),
                    tick["requests"].as_u64().unwrap() != 0,
                    "post-return tick {index}"
                );
            }
            assert_eq!(lifecycle.take_return(id).unwrap(), Some(action));
            assert!(!lifecycle.suspended() || action == BattleReturn::GameOver);
        }
    }

    #[test]
    fn contact_preserves_strict_boundaries_and_stored_near_distance() {
        let mut contact = contact();
        assert_eq!(contact.approach(), Some(EncounterApproach::PartyBehind));
        contact.enemy.position[2] = 60.0;
        assert_eq!(contact.approach(), None);
        contact.enemy.position[2] = f32::from_bits(60.0f32.to_bits() - 1);
        assert_eq!(contact.approach(), Some(EncounterApproach::PartyBehind));
        contact.enemy.logical_height = 24.0;
        assert_eq!(contact.approach(), None);
        contact.enemy.logical_height = f32::from_bits(24.0f32.to_bits() - 1);
        assert_eq!(contact.approach(), Some(EncounterApproach::PartyBehind));
        contact.enemy.position = [0.004, 0.0, f32::from_bits(12.0f32.to_bits() - 1)];
        assert_eq!(contact.approach(), Some(EncounterApproach::PartyBehind));
        contact.enemy.position[0] = 0.0;
        assert_eq!(contact.approach(), Some(EncounterApproach::Normal));
    }

    #[test]
    fn contact_rejects_missing_blocked_or_malformed_actors_without_rng() {
        let mut contact = contact();
        contact.player = None;
        assert_eq!(contact.approach(), None);
        contact.player = Some(actor([0.0; 3], [0.0, 0.0, 1.0]));
        contact.blocking_counts = [0, 1];
        assert_eq!(contact.approach(), None);
        contact.blocking_counts = [0, 0];
        contact.enemy.radius = -1.0;
        assert_eq!(contact.approach(), None);
        contact.enemy.radius = 30.0;
        contact.enemy.position[0] = f32::NAN;
        assert_eq!(contact.approach(), None);
    }

    #[test]
    fn encounter_wait_registry_preserves_duplicates_order_selective_clear_and_explicit_prune() {
        use crate::scripting::sce::vm::ScriptInstanceId;

        let mut waits = EncounterWaitRegistry::new();
        assert!(waits.is_idle());
        assert_eq!(waits.blocking_counts(), [0, 0]);

        // 53d1a0: append without deduplicating.
        waits.add_node(10);
        waits.add_node(20);
        waits.add_node(10);
        waits.add_script(ScriptInstanceId(1));
        waits.add_script(ScriptInstanceId(2));
        waits.add_script(ScriptInstanceId(1));
        assert_eq!(waits.blocking_counts(), [3, 3]);
        assert!(!waits.is_idle());

        // 53d2d0 does not prune implicitly even after an instance dies or a node completes.
        assert_eq!(waits.blocking_counts(), [3, 3]);

        // 53d1e0: explicit prune removes dead scripts and completed nodes,
        // preserving survivor order and duplicates.
        waits.prune(
            |id| id == ScriptInstanceId(1),
            |node_id| match node_id {
                10 => Some(NodeWaitState {
                    active: true,
                    kind: 22,
                    state: 1,
                    pending: 0,
                }),
                20 => Some(NodeWaitState {
                    active: true,
                    kind: 22,
                    state: 2,
                    pending: 0,
                }),
                _ => None,
            },
        );
        assert_eq!(waits.node_waits(), &[10, 10]);
        assert_eq!(
            waits.script_waits(),
            &[ScriptInstanceId(1), ScriptInstanceId(1)]
        );
        assert_eq!(waits.blocking_counts(), [2, 2]);

        // 53d1d0: clear_nodes clears ONLY the node list; script waits persist.
        waits.clear_nodes();
        assert!(waits.node_waits().is_empty());
        assert_eq!(
            waits.script_waits(),
            &[ScriptInstanceId(1), ScriptInstanceId(1)]
        );
        assert_eq!(waits.blocking_counts(), [0, 2]);

        // Pruning after script destruction empties the registry.
        waits.prune(|_| false, |_| None);
        assert!(waits.is_idle());
        assert_eq!(waits.blocking_counts(), [0, 0]);
    }

    #[test]
    #[ignore = "requires PAL3_WORLD_ENCOUNTER_ORACLE"]
    fn original_world_encounter_contacts_gates_and_facing_match() {
        #[derive(Deserialize)]
        struct Contact {
            enemy_position: [f32; 3],
            player_position: [f32; 3],
            enemy_forward: [f32; 3],
            player_forward: [f32; 3],
            radii: [f32; 2],
            heights: [f32; 2],
            enabled: bool,
            activity: i32,
            has_player: bool,
            player_action: i32,
            game_mode: i32,
            blockers: [i32; 2],
            opening: Option<u8>,
        }
        #[derive(Deserialize)]
        struct Facing {
            position: [f32; 3],
            forward: [f32; 3],
            target: [f32; 3],
            result: bool,
        }
        #[derive(Deserialize)]
        struct Oracle {
            contacts: Vec<Contact>,
            gates: Vec<Contact>,
            facing: Vec<Facing>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_WORLD_ENCOUNTER_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(
            !oracle.contacts.is_empty() && !oracle.gates.is_empty() && !oracle.facing.is_empty()
        );
        for (index, case) in oracle.contacts.iter().chain(&oracle.gates).enumerate() {
            let actual = EncounterContact {
                enemy: ContactActor {
                    radius: case.radii[0],
                    logical_height: case.heights[0],
                    ..actor(case.enemy_position, case.enemy_forward)
                },
                player: case.has_player.then_some(ContactActor {
                    radius: case.radii[1],
                    logical_height: case.heights[1],
                    ..actor(case.player_position, case.player_forward)
                }),
                enemy_enabled: case.enabled,
                role_input_counter: case.activity,
                player_action: case.player_action,
                game_mode: case.game_mode,
                blocking_counts: case.blockers,
            };
            assert_eq!(
                actual.approach().map(|value| value as u8),
                case.opening,
                "contact {index}"
            );
        }
        for (index, case) in oracle.facing.iter().enumerate() {
            assert_eq!(
                facing(actor(case.position, case.forward), case.target),
                Some(case.result),
                "facing {index}"
            );
        }
    }
}
