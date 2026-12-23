use crate::openpal3::states::stats::Resources;

use super::{native_integer, resource_feedback::FeedbackKind, timeline::ACTOR_SLOTS};

#[derive(Clone, Copy, Debug)]
pub struct ResourceNotice {
    pub kind: FeedbackKind,
    pub duration: f32,
}

/// Mitigated HP and discounted MP losses before clamping, for PAL3A opcode 216.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(in crate::openpal3) struct PartyResourceLosses {
    pub hp: i32,
    pub mp: i32,
}

impl PartyResourceLosses {
    pub(super) fn accumulate(&mut self, other: Self) {
        self.hp = self.hp.wrapping_add(other.hp);
        self.mp = self.mp.wrapping_add(other.mp);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CombatVitals {
    pub current: Resources,
    pub maximum: Resources,
    pub enabled: bool,
    pub removed: bool,
    pub invulnerable: bool,
    pub defending: bool,
    pub money_shield: bool,
    pub qi_discount_percent: f32,
    pub mp_discount_percent: f32,
    party_losses: Option<PartyResourceLosses>,
}

pub(super) struct HpMutation {
    pub nominal: i32,
    pub applied: bool,
}

impl CombatVitals {
    pub fn new(maximum: Resources, current: Resources) -> Self {
        Self {
            current,
            maximum,
            enabled: true,
            removed: false,
            invulnerable: false,
            defending: false,
            money_shield: false,
            qi_discount_percent: 0.0,
            mp_discount_percent: 0.0,
            party_losses: None,
        }
    }

    pub(super) fn track_party_losses(&mut self) {
        self.party_losses = Some(PartyResourceLosses::default());
    }

    pub(super) fn party_losses(&self) -> PartyResourceLosses {
        self.party_losses.unwrap_or_default()
    }

    /// Native 0x4f2c70 with ordinary lethal cleanup at 0x5136d0.
    /// Healing returns its nominal amount; read HP before/after for actual gain.
    /// Special boss removal/linked-slot policies belong to the battle dispatcher.
    pub fn change_hp(&mut self, delta: i32, money: &mut i32) -> i32 {
        self.change_hp_under_policy(delta, money, false)
    }

    /// The publisher returns whether the native notice group was allocated.
    /// Visibility suppresses HP notices, but not money-shield spending notices.
    /// Successful publication caps the healing return; allocation failure does not.
    pub fn change_hp_with_notices(
        &mut self,
        delta: i32,
        money: &mut i32,
        visible: bool,
        publish: impl FnMut(ResourceNotice) -> bool,
    ) -> i32 {
        self.mutate_hp_with_notices(delta, money, false, visible, publish)
            .nominal
    }

    pub(super) fn change_hp_under_policy(
        &mut self,
        delta: i32,
        money: &mut i32,
        restore_hp: bool,
    ) -> i32 {
        self.mutate_hp(delta, money, restore_hp).nominal
    }

    pub(super) fn mutate_hp(
        &mut self,
        delta: i32,
        money: &mut i32,
        restore_hp: bool,
    ) -> HpMutation {
        self.mutate_hp_with_notices(delta, money, restore_hp, false, |_| false)
    }

    pub(super) fn mutate_hp_with_notices(
        &mut self,
        mut delta: i32,
        money: &mut i32,
        restore_hp: bool,
        visible: bool,
        mut publish: impl FnMut(ResourceNotice) -> bool,
    ) -> HpMutation {
        if !self.enabled {
            self.current.hp = 0;
            return HpMutation {
                nominal: 0,
                applied: false,
            };
        }
        if self.removed || self.invulnerable {
            return HpMutation {
                nominal: 0,
                applied: false,
            };
        }
        if delta < -1 && self.defending {
            delta /= 2;
        }
        if delta < 0 && self.money_shield {
            if *money >= delta.wrapping_neg() {
                *money = money.wrapping_add(delta).max(0);
                publish(ResourceNotice {
                    kind: FeedbackKind::Money { amount: delta },
                    duration: 3.,
                });
                return HpMutation {
                    nominal: 0,
                    applied: false,
                };
            }
            let spent = *money;
            delta = delta.wrapping_add(spent);
            *money = 0;
            if spent > 0 {
                publish(ResourceNotice {
                    kind: FeedbackKind::Money {
                        amount: spent.wrapping_neg(),
                    },
                    duration: 3.,
                });
            }
        }
        if delta < 0
            && let Some(losses) = &mut self.party_losses
        {
            losses.hp = losses.hp.wrapping_sub(delta);
        }
        let before = self.current.hp;
        self.current.hp = clamp_resource(before.wrapping_add(delta), self.maximum.hp);
        if restore_hp {
            self.current.hp = self.maximum.hp;
        }
        if self.current.hp <= 0 {
            self.current.hp = 0;
            self.defending = false;
        }
        if visible {
            let amount = if delta > 0 {
                delta.min(self.maximum.hp.wrapping_sub(before))
            } else {
                delta
            };
            if publish(ResourceNotice {
                kind: FeedbackKind::Number {
                    amount,
                    color: if delta > 0 { 0xff00ff00 } else { 0 },
                },
                duration: if delta > 0 { 2.5 } else { 2. },
            }) && delta > 0
            {
                delta = amount;
            }
        }
        let nominal = if delta > 0 {
            delta
        } else {
            before
                .wrapping_sub(self.current.hp)
                .wrapping_abs()
                .wrapping_neg()
        };
        HpMutation {
            nominal,
            applied: true,
        }
    }

    /// Native 0x4f3020: gains are not blocked by invulnerability or removal.
    pub fn change_qi(&mut self, delta: i32) -> i32 {
        self.change_qi_with_notices(delta, false, |_| false)
    }

    /// Native notification-disabled mutations retain the discounted nominal return.
    pub fn change_qi_with_notices(
        &mut self,
        delta: i32,
        notify: bool,
        mut publish: impl FnMut(ResourceNotice) -> bool,
    ) -> i32 {
        if delta == 0 || !self.enabled {
            return 0;
        }
        let delta = discounted_cost(delta, self.qi_discount_percent);
        let before = self.current.qi;
        self.current.qi = clamp_resource(self.current.qi.wrapping_add(delta), self.maximum.qi);
        notified_delta(
            delta,
            before,
            self.maximum.qi,
            notify,
            0xfffbe0a2,
            &mut publish,
        )
    }

    /// Native 0x4f31c0: invulnerability blocks gains, but not spending.
    pub fn change_mp(&mut self, delta: i32) -> i32 {
        self.change_mp_with_notices(delta, false, |_| false)
    }

    pub fn change_mp_with_notices(
        &mut self,
        delta: i32,
        notify: bool,
        mut publish: impl FnMut(ResourceNotice) -> bool,
    ) -> i32 {
        if delta == 0 || !self.enabled || (self.invulnerable && delta > 0) {
            return 0;
        }
        let delta = discounted_cost(delta, self.mp_discount_percent);
        if delta < 0
            && let Some(losses) = &mut self.party_losses
        {
            losses.mp = losses.mp.wrapping_sub(delta);
        }
        let before = self.current.mp;
        self.current.mp = clamp_resource(self.current.mp.wrapping_add(delta), self.maximum.mp);
        notified_delta(
            delta,
            before,
            self.maximum.mp,
            notify,
            0xfffaa8d5,
            &mut publish,
        )
    }
}

fn notified_delta(
    delta: i32,
    before: i32,
    maximum: i32,
    notify: bool,
    color: u32,
    publish: &mut impl FnMut(ResourceNotice) -> bool,
) -> i32 {
    if notify {
        let amount = if delta > 0 {
            delta.min(maximum.wrapping_sub(before))
        } else if before.wrapping_add(delta) < 0 {
            before.wrapping_neg()
        } else {
            delta
        };
        if publish(ResourceNotice {
            kind: FeedbackKind::Number { amount, color },
            duration: 2.5,
        }) {
            return amount;
        }
    }
    delta
}

fn clamp_resource(value: i32, maximum: i32) -> i32 {
    if value > maximum {
        maximum
    } else {
        value.max(0)
    }
}

fn discounted_cost(delta: i32, percent: f32) -> i32 {
    if delta >= 0 {
        return delta;
    }
    let discount =
        native_integer((f64::from(delta) * f64::from(percent) * f64::from(0.01f32)) as f32);
    delta.wrapping_sub(discount)
}

#[derive(Debug, Clone, Copy)]
pub enum CombatSide {
    Party,
    Enemies,
}

#[derive(Debug, Clone, Copy)]
pub enum DefeatCheck {
    Health,
    Enabled,
}

/// Native 0x4ed0a0/0x4ed100 distinguish HP from normalized enabled state.
/// Removed enemies do not prevent completion even if their HP remains positive.
pub fn side_defeated(
    actors: &[Option<CombatVitals>; ACTOR_SLOTS],
    side: CombatSide,
    check: DefeatCheck,
) -> bool {
    let range = match side {
        CombatSide::Party => 0..5,
        CombatSide::Enemies => 5..ACTOR_SLOTS,
    };
    !range.filter_map(|slot| actors[slot].as_ref()).any(|actor| {
        if matches!(side, CombatSide::Enemies) && actor.removed {
            return false;
        }
        match check {
            DefeatCheck::Health => actor.current.hp > 0,
            DefeatCheck::Enabled => actor.enabled,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vitals() -> CombatVitals {
        CombatVitals::new(
            Resources {
                hp: 100,
                qi: 40,
                mp: 50,
            },
            Resources {
                hp: 30,
                qi: 10,
                mp: 20,
            },
        )
    }

    #[test]
    fn m19_carryover_counts_mitigated_losses_before_clamping_and_ignores_healing() {
        let mut actor = vitals();
        actor.track_party_losses();
        actor.current.hp = 10;
        actor.current.mp = 3;
        actor.defending = true;
        actor.mp_discount_percent = 25.0;
        let mut money = 0;
        assert_eq!(actor.change_hp(-41, &mut money), -10);
        actor.change_mp(-40);
        assert_eq!((actor.current.hp, actor.current.mp), (0, 0));
        actor.change_hp(10, &mut money);
        actor.change_mp(3);
        assert_eq!(actor.party_losses(), PartyResourceLosses { hp: 20, mp: 30 });
    }

    #[test]
    fn notice_allocation_changes_capped_returns_without_changing_resource_mutations() {
        for allocated in [false, true] {
            let mut actor = vitals();
            let mut money = 0;
            let mut notices = Vec::new();
            assert_eq!(
                actor.change_hp_with_notices(200, &mut money, true, |notice| {
                    notices.push(notice);
                    allocated
                }),
                if allocated { 70 } else { 200 }
            );
            assert_eq!(actor.current.hp, 100);
            assert!(matches!(
                notices[0].kind,
                FeedbackKind::Number { amount: 70, .. }
            ));
            assert_eq!(
                actor.change_qi_with_notices(-350, true, |_| allocated),
                if allocated { -10 } else { -350 }
            );
            assert_eq!(
                actor.change_mp_with_notices(200, true, |_| allocated),
                if allocated { 30 } else { 200 }
            );
            assert_eq!((actor.current.qi, actor.current.mp), (0, 50));
        }
        let mut actor = vitals();
        assert_eq!(
            actor.change_qi_with_notices(-350, false, |_| unreachable!()),
            -350
        );
        assert_eq!(
            actor.change_mp_with_notices(200, false, |_| unreachable!()),
            200
        );
    }

    #[test]
    fn shield_spending_precedes_unclamped_hp_notice_and_ignores_actor_visibility() {
        for visible in [false, true] {
            let mut actor = vitals();
            actor.defending = true;
            actor.money_shield = true;
            let mut money = 10;
            let mut notices = Vec::new();
            assert_eq!(
                actor.change_hp_with_notices(-350, &mut money, visible, |notice| {
                    notices.push(notice);
                    true
                }),
                -30
            );
            assert_eq!((actor.current.hp, money), (0, 0));
            assert!(matches!(
                notices[0].kind,
                FeedbackKind::Money { amount: -10 }
            ));
            assert_eq!(notices.len(), if visible { 2 } else { 1 });
            if visible {
                assert!(matches!(
                    notices[1].kind,
                    FeedbackKind::Number { amount: -165, .. }
                ));
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_RESOURCE_NOTICE_ORACLE"]
    fn original_resource_notices_preserve_payload_order_allocation_and_returns() {
        fn resource(value: &serde_json::Value) -> Resources {
            Resources {
                hp: value[0].as_i64().unwrap() as i32,
                qi: value[1].as_i64().unwrap() as i32,
                mp: value[2].as_i64().unwrap() as i32,
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_RESOURCE_NOTICE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let input = &case["input"];
            let expected = &case["result"];
            let mut actor =
                CombatVitals::new(resource(&input["maximum"]), resource(&input["current"]));
            actor.enabled = input["enabled"].as_bool().unwrap();
            actor.removed = input["removed"].as_bool().unwrap();
            actor.invulnerable = input["invulnerable"].as_bool().unwrap();
            actor.defending = input["defending"].as_bool().unwrap();
            actor.money_shield = input["money_shield"].as_bool().unwrap();
            actor.qi_discount_percent = input["qi_discount"].as_f64().unwrap() as f32;
            actor.mp_discount_percent = input["mp_discount"].as_f64().unwrap() as f32;
            let mut money = input["money"].as_i64().unwrap() as i32;
            let delta = input["delta"].as_i64().unwrap() as i32;
            let slot = input["slot"].as_i64().unwrap() as i32;
            let mut allocations = Vec::new();
            let mut notices = Vec::new();
            let mut publish = |notice: ResourceNotice| {
                let (group, callback, amount, payload) = match notice.kind {
                    FeedbackKind::Number { amount, color } => {
                        (6, "0x4fdb10", amount, [amount, slot, color as i32])
                    }
                    FeedbackKind::Money { amount } => (8, "0x4fdfc0", amount, [2, slot, amount]),
                    FeedbackKind::Witch { amount } => (8, "0x4fdfc0", amount, [1, slot, amount]),
                    FeedbackKind::Miss => unreachable!("not a resource mutation notice"),
                };
                allocations.push(group);
                if !input["allocate"].as_bool().unwrap() {
                    return false;
                }
                notices.push(serde_json::json!({
                    "callback": callback,
                    "amount": amount,
                    "slot": slot,
                    "payload": payload,
                    "duration": notice.duration,
                }));
                true
            };
            let returned = match input["resource"].as_str().unwrap() {
                "hp" => {
                    actor
                        .mutate_hp_with_notices(
                            delta,
                            &mut money,
                            input["restore"].as_bool().unwrap() && slot == 10,
                            input["visible"].as_bool().unwrap(),
                            &mut publish,
                        )
                        .nominal
                }
                "qi" => actor.change_qi_with_notices(
                    delta,
                    input["notify"].as_bool().unwrap(),
                    &mut publish,
                ),
                "mp" => actor.change_mp_with_notices(
                    delta,
                    input["notify"].as_bool().unwrap(),
                    &mut publish,
                ),
                other => panic!("unknown resource {other}"),
            };
            assert_eq!(
                returned,
                expected["returned"].as_i64().unwrap() as i32,
                "{case}"
            );
            assert_eq!(actor.current, resource(&expected["current"]), "{case}");
            assert_eq!(money, expected["money"].as_i64().unwrap() as i32, "{case}");
            assert_eq!(
                actor.defending,
                expected["defending"].as_bool().unwrap(),
                "{case}"
            );
            assert_eq!(
                serde_json::json!(allocations),
                expected["allocations"],
                "{case}"
            );
            assert_eq!(serde_json::json!(notices), expected["notices"], "{case}");
        }
    }

    #[test]
    fn defending_precedes_currency_absorption_and_lethal_damage_clamps() {
        let mut actor = vitals();
        actor.defending = true;
        actor.money_shield = true;
        let mut money = 10;
        assert_eq!(actor.change_hp(-31, &mut money), -5);
        assert_eq!((actor.current.hp, money), (25, 0));
        assert_eq!(actor.change_hp(-100, &mut money), -25);
        assert_eq!(actor.current.hp, 0);
        assert!(!actor.defending);
        let mut actor = vitals();
        actor.money_shield = true;
        money = 31;
        assert_eq!(actor.change_hp(-31, &mut money), 0);
        assert_eq!((actor.current.hp, money), (30, 0));
    }

    #[test]
    fn resource_gates_discounts_and_nominal_returns_match_native_rules() {
        let mut actor = vitals();
        let mut money = 0;
        actor.invulnerable = true;
        assert_eq!(actor.change_hp(-30, &mut money), 0);
        assert_eq!(actor.change_mp(31), 0);
        assert_eq!(actor.change_qi(31), 31);
        assert_eq!(actor.current.qi, 40);
        actor.mp_discount_percent = 25.0;
        assert_eq!(actor.change_mp(-31), -23);
        assert_eq!(actor.current.mp, 0);
        actor.invulnerable = false;
        assert_eq!(actor.change_hp(200, &mut money), 200);
        assert_eq!(actor.current.hp, 100);
        actor.removed = true;
        assert_eq!(actor.change_hp(-30, &mut money), 0);
        assert_eq!(actor.change_mp(1), 1);
        actor.enabled = false;
        assert_eq!(actor.change_qi(-10), 0);
        assert_eq!(actor.change_hp(10, &mut money), 0);
        assert_eq!(actor.current.hp, 0);
    }

    #[test]
    fn defeat_checks_preserve_death_animation_and_enemy_removal_distinctions() {
        let mut actors = std::array::from_fn(|_| None);
        let mut party = vitals();
        party.current.hp = 0;
        actors[0] = Some(party);
        assert!(side_defeated(
            &actors,
            CombatSide::Party,
            DefeatCheck::Health
        ));
        assert!(!side_defeated(
            &actors,
            CombatSide::Party,
            DefeatCheck::Enabled
        ));
        let mut enemy = vitals();
        enemy.removed = true;
        actors[5] = Some(enemy);
        assert!(side_defeated(
            &actors,
            CombatSide::Enemies,
            DefeatCheck::Health
        ));
        assert!(side_defeated(
            &actors,
            CombatSide::Enemies,
            DefeatCheck::Enabled
        ));
    }

    #[test]
    #[ignore = "requires PAL3_RESOURCE_ORACLE"]
    fn original_resource_mutations_and_defeat_predicates_match() {
        use serde::Deserialize;

        #[derive(Deserialize)]
        struct Input {
            resource: String,
            current: [i32; 3],
            maximum: [i32; 3],
            delta: i32,
            money: i32,
            enabled: bool,
            removed: bool,
            invulnerable: bool,
            defending: bool,
            money_shield: bool,
            qi_discount: f32,
            mp_discount: f32,
        }
        #[derive(Deserialize)]
        struct ResultState {
            current: [i32; 3],
            money: i32,
            defending: bool,
            enabled: bool,
            removed: bool,
            returned: i32,
        }
        #[derive(Deserialize)]
        struct Case {
            input: Input,
            result: ResultState,
        }
        #[derive(Deserialize)]
        struct Actor {
            hp: i32,
            enabled: bool,
            removed: bool,
        }
        #[derive(Deserialize)]
        struct Outcome {
            actors: [Option<Actor>; ACTOR_SLOTS],
            result: [bool; 4],
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
            outcomes: Vec<Outcome>,
        }
        fn resources(values: [i32; 3]) -> Resources {
            Resources {
                hp: values[0],
                qi: values[1],
                mp: values[2],
            }
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_RESOURCE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty() && !oracle.outcomes.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let input = &case.input;
            let mut actor = CombatVitals::new(resources(input.maximum), resources(input.current));
            actor.enabled = input.enabled;
            actor.removed = input.removed;
            actor.invulnerable = input.invulnerable;
            actor.defending = input.defending;
            actor.money_shield = input.money_shield;
            actor.qi_discount_percent = input.qi_discount;
            actor.mp_discount_percent = input.mp_discount;
            let mut money = input.money;
            let returned = match input.resource.as_str() {
                "hp" => actor.change_hp(input.delta, &mut money),
                "qi" => actor.change_qi(input.delta),
                "mp" => actor.change_mp(input.delta),
                _ => panic!("Unknown native resource"),
            };
            assert_eq!(
                actor.current,
                resources(case.result.current),
                "resource case {index}"
            );
            assert_eq!(
                (
                    money,
                    actor.defending,
                    actor.enabled,
                    actor.removed,
                    returned
                ),
                (
                    case.result.money,
                    case.result.defending,
                    case.result.enabled,
                    case.result.removed,
                    case.result.returned
                ),
                "flags/return case {index}"
            );
        }
        for (index, outcome) in oracle.outcomes.iter().enumerate() {
            let actors = std::array::from_fn(|slot| {
                outcome.actors[slot].as_ref().map(|input| {
                    let mut actor = vitals();
                    actor.current.hp = input.hp;
                    actor.enabled = input.enabled;
                    actor.removed = input.removed;
                    actor
                })
            });
            let actual = [
                side_defeated(&actors, CombatSide::Party, DefeatCheck::Health),
                side_defeated(&actors, CombatSide::Party, DefeatCheck::Enabled),
                side_defeated(&actors, CombatSide::Enemies, DefeatCheck::Health),
                side_defeated(&actors, CombatSide::Enemies, DefeatCheck::Enabled),
            ];
            assert_eq!(actual, outcome.result, "defeat case {index}");
        }
        eprintln!(
            "Compared {} native resource cases and {} defeat configurations",
            oracle.cases.len(),
            oracle.outcomes.len()
        );
    }
}
