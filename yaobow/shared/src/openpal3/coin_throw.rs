use super::states::stats::Attributes;
use radiance::math::Vec3;

pub(super) const REWARD_TOTAL: i32 = 5_000;
pub(super) const G_BINHUA: i16 = i16::MIN + 9;
pub(super) const STAKE_LABELS: [&str; 4] = ["throw1", "throw10", "throw100", "throw0"];
pub(super) const REWARD_LABELS: [&str; 2] = ["AddSpeed", "AddLuck"];

#[derive(Clone, Copy)]
pub(super) enum Stake {
    One,
    Ten,
    Hundred,
}

impl Stake {
    pub(super) fn from_row(row: i32) -> Option<Self> {
        match row {
            0 => Some(Self::One),
            1 => Some(Self::Ten),
            2 => Some(Self::Hundred),
            _ => None,
        }
    }

    pub(super) fn gold(self) -> i32 {
        match self {
            Self::One => 1,
            Self::Ten => 10,
            Self::Hundred => 100,
        }
    }

    pub(super) fn roll_item(self, next_random: impl FnOnce() -> u16) -> Option<i32> {
        let cutoff = match self {
            Self::One => 90,
            Self::Ten => 75,
            Self::Hundred => 25,
        };
        let roll = next_random() % 100;
        (roll > cutoff).then(|| [6205, 6201, 6207, 6101, 6102, 6203][usize::from(roll % 6)])
    }
}

pub(super) fn reward_bonus(row: i32) -> Option<Attributes> {
    match row {
        0 => Some(Attributes {
            speed: 2,
            ..Default::default()
        }),
        1 => Some(Attributes {
            luck: 2,
            ..Default::default()
        }),
        _ => None,
    }
}

pub(super) fn ray_depth(origin: Vec3, direction: Vec3, min: Vec3, max: Vec3) -> Option<f32> {
    let start = [origin.x, origin.y, origin.z];
    let dir = [direction.x, direction.y, direction.z];
    let lo = [min.x, min.y, min.z];
    let hi = [max.x, max.y, max.z];
    let parallel = dir.map(|value| f64::from(value).abs() < 1e-6);
    let within = |axis: usize| (lo[axis]..=hi[axis]).contains(&start[axis]);
    // GBEngine's parallel branches check only these origin coordinates.
    if parallel.iter().any(|value| *value) {
        let axes = match parallel {
            [true, true, _] | [false, false, true] => [0, 1],
            [true, false, _] => [0, 2],
            _ => [1, 2],
        };
        let center = Vec3::scalar_mul(0.5, &Vec3::add(&min, &max));
        return axes
            .into_iter()
            .all(within)
            .then(|| Vec3::dot(&Vec3::sub(&center, &origin), &direction).max(0.));
    }
    let mut near = 0_f32;
    let mut far = f32::MAX;
    for axis in 0..3 {
        let a = (lo[axis] - start[axis]) / dir[axis];
        let b = (hi[axis] - start[axis]) / dir[axis];
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (near <= far).then_some(near)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameType, openpal3::states::persistent_state::PersistentState};

    #[test]
    fn coin_throw_only_debits_affordable_paid_rows_and_round_trips_total() {
        for (row, price) in [(0, 1), (1, 10), (2, 100)] {
            let stake = Stake::from_row(row).unwrap();
            let mut state = PersistentState::new(GameType::PAL3.app_name().into());
            state.add_money(price - 1);
            let before = serde_json::to_value(&state).unwrap();
            for row in [-1, 3, 4] {
                assert!(
                    Stake::from_row(row)
                        .and_then(|s| state.pay_coin_throw(s))
                        .is_none()
                );
            }
            assert_eq!(state.pay_coin_throw(stake), None);
            assert_eq!(serde_json::to_value(&state).unwrap(), before);

            state.add_money(1);
            assert_eq!(state.pay_coin_throw(stake), Some(price));
            assert_eq!(state.money(), 0);
            let mut restored: PersistentState =
                serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
            restored.add_money(price);
            assert_eq!(restored.pay_coin_throw(stake), Some(2 * price));

            let mut overflow = before;
            overflow["coin_throw_total"] = i32::MAX.into();
            overflow["money"] = price.into();
            let mut state: PersistentState = serde_json::from_value(overflow.clone()).unwrap();
            assert_eq!(state.pay_coin_throw(stake), None);
            assert_eq!(serde_json::to_value(&state).unwrap(), overflow);
        }

        let mut sequel = PersistentState::new(GameType::PAL3A.app_name().into());
        sequel.add_money(100);
        assert_eq!(sequel.pay_coin_throw(Stake::Hundred), None);
        assert_eq!((sequel.money(), sequel.coin_throw_total()), (100, 0));
    }

    #[test]
    fn coin_throw_ordinary_reward_uses_one_reduced_roll_for_both_decisions() {
        for (stake, cutoff, first_item) in [
            (Stake::One, 90, 6201),
            (Stake::Ten, 75, 6102),
            (Stake::Hundred, 25, 6207),
        ] {
            assert_eq!(stake.roll_item(|| cutoff + 100), None);
            let mut calls = 0;
            assert_eq!(
                stake.roll_item(|| {
                    calls += 1;
                    cutoff + 101
                }),
                Some(first_item)
            );
            assert_eq!(calls, 1);
        }
        for (roll, item) in (90..96).zip([6205, 6201, 6207, 6101, 6102, 6203]) {
            assert_eq!(Stake::Hundred.roll_item(|| roll + 100), Some(item));
        }
    }

    #[test]
    fn coin_throw_milestone_keeps_the_total_and_applies_only_the_selected_bonus() {
        let mut state = PersistentState::new(GameType::PAL3.app_name().into());
        let mut save = serde_json::to_value(&state).unwrap();
        save["coin_throw_total"] = (REWARD_TOTAL - 2).into();
        state = serde_json::from_value(save).unwrap();
        state.add_money(3);
        assert_eq!(state.pay_coin_throw(Stake::One), Some(4999));
        assert_eq!(state.pay_coin_throw(Stake::One), Some(5000));
        assert_eq!(state.pay_coin_throw(Stake::One), Some(5001));
        assert!(reward_bonus(-1).is_none());
        assert!(reward_bonus(2).is_none());
        let speed = reward_bonus(0).unwrap();
        let luck = reward_bonus(1).unwrap();
        assert_eq!(
            speed,
            Attributes {
                speed: 2,
                ..Default::default()
            }
        );
        assert_eq!(
            luck,
            Attributes {
                luck: 2,
                ..Default::default()
            }
        );
    }

    #[test]
    fn coin_throw_ray_uses_degenerate_bounds_and_native_parallel_branches() {
        let origin = Vec3::new(1049., 80., -369.);
        let zero = Vec3::new_zeros();
        assert!(ray_depth(origin, Vec3::new(-1049., -80., 369.), zero, zero).is_some());
        assert!(ray_depth(origin, Vec3::new(-1049., -80., 370.), zero, zero).is_none());
        assert!(ray_depth(origin, Vec3::new(0., 0., 1.), zero, zero).is_none());
        assert!(ray_depth(Vec3::new(0., 0., 10.), Vec3::new(0., 0., 1.), zero, zero).is_some());
        assert!(ray_depth(Vec3::new(10., 0., 0.), Vec3::new(1., 1., 0.), zero, zero).is_none());
        assert!(ray_depth(Vec3::new(10., 0., 0.), Vec3::new(1., 0., 0.), zero, zero).is_some());
    }
}
