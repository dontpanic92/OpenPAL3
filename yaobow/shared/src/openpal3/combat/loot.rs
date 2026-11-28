use super::CombatRng;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StealPool {
    pub money: i32,
    pub item_id: u32,
    pub item_count: i32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TheftReport {
    pub money: i32,
    /// Immediate inventory publication; the host must apply this grant once.
    pub item: Option<(u32, i32)>,
    pub presented: bool,
}

impl StealPool {
    /// Native 0x4f17c0: money first, then items, one draw per positive pool.
    /// Both pools are depleted even if notice allocation fails. A successful
    /// money notice is reused for items; otherwise item allocation is retried.
    pub fn take(
        &mut self,
        rng: &mut CombatRng,
        mut allocate_notice: impl FnMut() -> bool,
    ) -> TheftReport {
        let mut report = TheftReport::default();
        if self.money > 0 {
            let amount = (rng.next_u15() % self.money as u32 + 1) as i32;
            self.money -= amount;
            report.presented = allocate_notice();
            if report.presented {
                report.money = amount;
            }
        }
        if self.item_id != 0 && self.item_count > 0 {
            let amount = (rng.next_u15() % self.item_count as u32 + 1) as i32;
            self.item_count -= amount;
            if !report.presented {
                report.presented = allocate_notice();
            }
            if report.presented {
                report.item = Some((self.item_id, amount));
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_notices_still_deplete_pools_and_item_notice_can_retry() {
        let pool = StealPool {
            money: 37,
            item_id: 6119,
            item_count: 11,
        };
        let mut failed = pool;
        let mut retry = pool;
        let mut failed_rng = CombatRng::new(6);
        let mut retry_rng = failed_rng;
        let report = failed.take(&mut failed_rng, || false);
        assert_eq!(report, TheftReport::default());
        assert!(failed.money < pool.money && failed.item_count < pool.item_count);
        let mut attempts = 0;
        let report = retry.take(&mut retry_rng, || {
            attempts += 1;
            attempts == 2
        });
        assert_eq!(retry, failed);
        assert_eq!(retry_rng, failed_rng);
        assert_eq!(report.money, 0);
        assert_eq!(
            report.item,
            Some((6119, pool.item_count - retry.item_count))
        );
        assert!(report.presented);
    }

    #[test]
    fn exhausted_or_ineligible_pools_do_not_draw_or_allocate() {
        let mut pool = StealPool {
            money: 1,
            item_id: 6119,
            item_count: 1,
        };
        let mut rng = CombatRng::new(6);
        let report = pool.take(&mut rng, || true);
        assert_eq!(report.money, 1);
        assert_eq!(report.item, Some((6119, 1)));
        let before = rng;
        assert_eq!(
            pool.take(&mut rng, || panic!("empty pools allocate no notice")),
            TheftReport::default()
        );
        pool.money = -1;
        pool.item_id = 0;
        pool.item_count = 11;
        assert_eq!(
            pool.take(&mut rng, || panic!("invalid pools allocate no notice")),
            TheftReport::default()
        );
        assert_eq!(rng, before);
    }

    #[test]
    #[ignore = "requires PAL3_THEFT_ORACLE"]
    fn original_theft_pools_awards_allocation_retries_and_rng_match() {
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct ResultState {
            pool: [i32; 3],
            wallet: i32,
            grants: Vec<(u32, i32)>,
            allocations: Vec<bool>,
            returned: bool,
            seed: u32,
            draws: u32,
        }
        #[derive(Deserialize)]
        struct Case {
            pool: [i32; 3],
            seed: u32,
            wallet: i32,
            allocation_results: Vec<bool>,
            result: ResultState,
        }
        #[derive(Deserialize)]
        struct Oracle {
            helpers: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_THEFT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.helpers.is_empty());
        for (index, case) in oracle.helpers.iter().enumerate() {
            let [money, item_id, item_count] = case.pool;
            let mut pool = StealPool {
                money,
                item_id: item_id as u32,
                item_count,
            };
            let mut rng = CombatRng::new(case.seed);
            let mut allocations = vec![];
            let report = pool.take(&mut rng, || {
                let available = case.allocation_results[allocations.len()];
                allocations.push(available);
                available
            });
            assert_eq!(
                [pool.money, pool.item_id as i32, pool.item_count],
                case.result.pool,
                "pool {index}"
            );
            assert_eq!(
                case.wallet.wrapping_add(report.money),
                case.result.wallet,
                "wallet {index}"
            );
            assert_eq!(
                report.item.into_iter().collect::<Vec<_>>(),
                case.result.grants,
                "items {index}"
            );
            assert_eq!(report.presented, case.result.returned, "return {index}");
            assert_eq!(allocations, case.result.allocations, "notices {index}");
            assert_eq!(
                (rng.state(), rng.draws()),
                (case.result.seed, case.result.draws),
                "RNG {index}"
            );
        }
        eprintln!(
            "Compared {} native theft helper cases",
            oracle.helpers.len()
        );
    }
}
