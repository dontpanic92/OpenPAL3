use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;
use crate::platform_time::Instant;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PerfMode {
    Disabled,
    Debug,
    Trace,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PerfConfig {
    pub mode: PerfMode,
    pub interval_frames: u64,
}

impl Default for PerfConfig {
    fn default() -> Self {
        Self {
            mode: PerfMode::Disabled,
            interval_frames: 120,
        }
    }
}

/// Initialize the process-wide perf configuration before the first perf
/// call. Returns `true` if this call installed the configuration, or
/// `false` if perf was already initialized.
pub fn init(config: PerfConfig) -> bool {
    let config = PerfConfig {
        mode: config.mode,
        interval_frames: config.interval_frames.max(1),
    };
    CONFIG.set(config).is_ok()
}

/// Read a [`PerfConfig`] from environment variables sharing `prefix`:
/// `<prefix>`, `<prefix>_LEVEL`, and `<prefix>_INTERVAL`.
///
/// Returns `None` when `<prefix>` is unset or does not enable perf.
pub fn config_from_env_prefix(prefix: &str) -> Option<PerfConfig> {
    let mode = match std::env::var(prefix) {
        Ok(value) if is_truthy(&value) => mode_from_level_env(prefix, PerfMode::Debug),
        Ok(value) if value.eq_ignore_ascii_case("trace") => PerfMode::Trace,
        Ok(value) if value.eq_ignore_ascii_case("debug") => PerfMode::Debug,
        _ => return None,
    };
    let interval_var = format!("{prefix}_INTERVAL");
    let interval_frames = std::env::var(&interval_var)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(match mode {
            PerfMode::Trace => 1,
            PerfMode::Debug | PerfMode::Disabled => 120,
        });

    Some(PerfConfig {
        mode,
        interval_frames,
    })
}

#[derive(Debug)]
pub struct TimerGuard {
    name: &'static str,
    start: Option<Instant>,
}

#[derive(Debug)]
enum MetricStats {
    Timing(TimingStats),
    Counter(CounterStats),
    Gauge(GaugeStats),
}

#[derive(Debug)]
struct TimingStats {
    calls: u64,
    total_ns: u128,
    min_ns: u64,
    max_ns: u64,
}

#[derive(Default, Debug)]
struct CounterStats {
    total: u64,
    frame: u64,
}

#[derive(Default, Debug)]
struct GaugeStats {
    last: u64,
    max: u64,
}

#[derive(Default, Debug)]
struct Registry {
    frame: u64,
    metrics: HashMap<&'static str, MetricStats>,
}

impl Default for TimingStats {
    fn default() -> Self {
        Self {
            calls: 0,
            total_ns: 0,
            min_ns: u64::MAX,
            max_ns: 0,
        }
    }
}

impl TimingStats {
    fn record(&mut self, duration: Duration) {
        let ns = duration.as_nanos();
        let ns_u64 = ns.min(u64::MAX as u128) as u64;
        self.calls = self.calls.saturating_add(1);
        self.total_ns = self.total_ns.saturating_add(ns);
        self.min_ns = self.min_ns.min(ns_u64);
        self.max_ns = self.max_ns.max(ns_u64);
    }
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::new(Registry::default());
}

static CONFIG: OnceLock<PerfConfig> = OnceLock::new();

pub fn enabled() -> bool {
    config().mode != PerfMode::Disabled
}

pub fn timer(name: &'static str) -> TimerGuard {
    TimerGuard {
        name,
        start: enabled().then(Instant::now),
    }
}

pub fn time<T>(name: &'static str, f: impl FnOnce() -> T) -> T {
    let _timer = timer(name);
    f()
}

pub fn count(name: &'static str, amount: u64) {
    if enabled() {
        record_count(name, amount);
    }
}

pub fn gauge(name: &'static str, value: u64) {
    if enabled() {
        record_gauge(name, value);
    }
}

/// Snapshot of a single metric, suitable for rendering in a diagnostic
/// overlay. Values are read-only copies; the underlying registry is
/// unaffected.
#[derive(Debug, Clone)]
pub enum MetricSnapshot {
    Timing {
        calls: u64,
        avg_ns: u64,
        max_ns: u64,
    },
    Counter {
        frame: u64,
        total: u64,
    },
    Gauge {
        last: u64,
        max: u64,
    },
}

impl MetricSnapshot {
    /// Pre-formatted single-line value, matching the `flush_frame`
    /// log output. Useful for overlays that want a one-shot string
    /// per metric.
    pub fn format_value(&self) -> String {
        match self {
            MetricSnapshot::Timing {
                calls,
                avg_ns,
                max_ns,
            } => format!(
                "calls={} avg={} max={}",
                calls,
                format_duration_ns(*avg_ns),
                format_duration_ns(*max_ns)
            ),
            MetricSnapshot::Counter { frame, total } => {
                format!("frame={} total={}", frame, total)
            }
            MetricSnapshot::Gauge { last, max } => format!("last={} max={}", last, max),
        }
    }
}

/// Read-only snapshot of all metrics currently tracked on this thread.
/// Returned sorted by metric name. Always callable, even when perf is
/// `Disabled` (returns an empty vec).
pub fn snapshot() -> Vec<(&'static str, MetricSnapshot)> {
    if !enabled() {
        return Vec::new();
    }
    REGISTRY.with(|registry| {
        let Ok(registry) = registry.try_borrow() else {
            return Vec::new();
        };
        let mut out: Vec<(&'static str, MetricSnapshot)> = registry
            .metrics
            .iter()
            .map(|(name, metric)| (*name, snapshot_metric(metric)))
            .collect();
        out.sort_by_key(|(name, _)| *name);
        out
    })
}

fn snapshot_metric(metric: &MetricStats) -> MetricSnapshot {
    match metric {
        MetricStats::Timing(stats) => {
            let avg_ns = if stats.calls == 0 {
                0
            } else {
                (stats.total_ns / stats.calls as u128).min(u64::MAX as u128) as u64
            };
            MetricSnapshot::Timing {
                calls: stats.calls,
                avg_ns,
                max_ns: stats.max_ns,
            }
        }
        MetricStats::Counter(stats) => MetricSnapshot::Counter {
            frame: stats.frame,
            total: stats.total,
        },
        MetricStats::Gauge(stats) => MetricSnapshot::Gauge {
            last: stats.last,
            max: stats.max,
        },
    }
}

pub fn flush_frame() {
    let config = config();
    if config.mode == PerfMode::Disabled {
        return;
    }

    let mut line = String::new();
    let should_log = REGISTRY.with(|registry| {
        let Ok(mut registry) = registry.try_borrow_mut() else {
            return false;
        };
        registry.frame = registry.frame.saturating_add(1);
        if registry.frame % config.interval_frames != 0 {
            return false;
        }

        line = format!("perf frame={}", registry.frame);
        let mut names = registry.metrics.keys().copied().collect::<Vec<_>>();
        names.sort_unstable();
        for name in names {
            if let Some(metric) = registry.metrics.get(name) {
                line.push(' ');
                append_metric(&mut line, name, metric);
            }
        }

        for metric in registry.metrics.values_mut() {
            if let MetricStats::Counter(stats) = metric {
                stats.frame = 0;
            }
        }
        true
    });

    if should_log {
        match config.mode {
            PerfMode::Trace | PerfMode::Debug => log::debug!("{}", line),
            PerfMode::Disabled => {}
        }
    }
}

impl Drop for TimerGuard {
    fn drop(&mut self) {
        if let Some(start) = self.start {
            record_timing(self.name, start.elapsed());
        }
    }
}

fn config() -> &'static PerfConfig {
    CONFIG.get_or_init(|| config_from_env_prefix("RADIANCE_PERF").unwrap_or_default())
}

fn mode_from_level_env(prefix: &str, default: PerfMode) -> PerfMode {
    let level_var = format!("{prefix}_LEVEL");
    match std::env::var(&level_var) {
        Ok(value) if value.eq_ignore_ascii_case("trace") => PerfMode::Trace,
        Ok(value) if value.eq_ignore_ascii_case("debug") => PerfMode::Debug,
        _ => default,
    }
}

fn is_truthy(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn record_timing(name: &'static str, duration: Duration) {
    REGISTRY.with(|registry| {
        let Ok(mut registry) = registry.try_borrow_mut() else {
            return;
        };
        match registry.metrics.entry(name) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if let MetricStats::Timing(stats) = entry.get_mut() {
                    stats.record(duration);
                }
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                let mut stats = TimingStats::default();
                stats.record(duration);
                entry.insert(MetricStats::Timing(stats));
            }
        }
    });
}

fn record_count(name: &'static str, amount: u64) {
    REGISTRY.with(|registry| {
        let Ok(mut registry) = registry.try_borrow_mut() else {
            return;
        };
        match registry.metrics.entry(name) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if let MetricStats::Counter(stats) = entry.get_mut() {
                    stats.total = stats.total.saturating_add(amount);
                    stats.frame = stats.frame.saturating_add(amount);
                }
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(MetricStats::Counter(CounterStats {
                    total: amount,
                    frame: amount,
                }));
            }
        }
    });
}

fn record_gauge(name: &'static str, value: u64) {
    REGISTRY.with(|registry| {
        let Ok(mut registry) = registry.try_borrow_mut() else {
            return;
        };
        match registry.metrics.entry(name) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if let MetricStats::Gauge(stats) = entry.get_mut() {
                    stats.last = value;
                    stats.max = stats.max.max(value);
                }
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(MetricStats::Gauge(GaugeStats {
                    last: value,
                    max: value,
                }));
            }
        }
    });
}

fn append_metric(line: &mut String, name: &str, metric: &MetricStats) {
    match metric {
        MetricStats::Timing(stats) => {
            let avg_ns = if stats.calls == 0 {
                0
            } else {
                (stats.total_ns / stats.calls as u128).min(u64::MAX as u128) as u64
            };
            line.push_str(&format!(
                "{} calls={} avg={} max={}",
                name,
                stats.calls,
                format_duration_ns(avg_ns),
                format_duration_ns(stats.max_ns)
            ));
        }
        MetricStats::Counter(stats) => {
            line.push_str(&format!(
                "{} frame={} total={}",
                name, stats.frame, stats.total
            ));
        }
        MetricStats::Gauge(stats) => {
            line.push_str(&format!("{} last={} max={}", name, stats.last, stats.max));
        }
    }
}

fn format_duration_ns(ns: u64) -> String {
    if ns >= 1_000_000 {
        format!("{:.2}ms", ns as f64 / 1_000_000.0)
    } else if ns >= 1_000 {
        format!("{:.2}us", ns as f64 / 1_000.0)
    } else {
        format!("{}ns", ns)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clear_registry() {
        REGISTRY.with(|registry| *registry.borrow_mut() = Registry::default());
    }

    #[test]
    fn disabled_api_does_not_panic() {
        let _timer = timer("perf.test.disabled_timer");
        count("perf.test.disabled_counter", 1);
        gauge("perf.test.disabled_gauge", 2);
        flush_frame();
    }

    #[test]
    fn counters_aggregate() {
        clear_registry();

        record_count("perf.test.counter", 2);
        record_count("perf.test.counter", 3);

        REGISTRY.with(|registry| {
            match registry
                .borrow()
                .metrics
                .get("perf.test.counter")
                .expect("counter metric should exist")
            {
                MetricStats::Counter(stats) => {
                    assert_eq!(stats.total, 5);
                    assert_eq!(stats.frame, 5);
                }
                other => panic!("unexpected metric kind: {:?}", other),
            }
        });
    }

    #[test]
    fn gauges_keep_last_and_max() {
        clear_registry();

        record_gauge("perf.test.gauge", 4);
        record_gauge("perf.test.gauge", 2);

        REGISTRY.with(|registry| {
            match registry
                .borrow()
                .metrics
                .get("perf.test.gauge")
                .expect("gauge metric should exist")
            {
                MetricStats::Gauge(stats) => {
                    assert_eq!(stats.last, 2);
                    assert_eq!(stats.max, 4);
                }
                other => panic!("unexpected metric kind: {:?}", other),
            }
        });
    }

    #[test]
    fn timer_guard_records_on_drop() {
        clear_registry();

        let guard = TimerGuard {
            name: "perf.test.timer",
            start: Some(Instant::now()),
        };
        drop(guard);

        REGISTRY.with(|registry| {
            match registry
                .borrow()
                .metrics
                .get("perf.test.timer")
                .expect("timer metric should exist")
            {
                MetricStats::Timing(stats) => assert_eq!(stats.calls, 1),
                other => panic!("unexpected metric kind: {:?}", other),
            }
        });
    }

    #[test]
    fn formats_duration_units() {
        assert_eq!(format_duration_ns(999), "999ns");
        assert_eq!(format_duration_ns(1_500), "1.50us");
        assert_eq!(format_duration_ns(1_500_000), "1.50ms");
    }
}
