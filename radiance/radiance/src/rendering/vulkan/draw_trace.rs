use std::ops::Range;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::rendering::{ScenePrepareContext, scene_preparer::ValidatedPreparedView};

const LOG_TARGET: &str = "radiance::main_draw_trace";
static WINDOW: OnceLock<Option<Range<usize>>> = OnceLock::new();
static NEXT_VIEW: AtomicUsize = AtomicUsize::new(0);

fn parse_window(value: &str) -> Option<Range<usize>> {
    let (start, end) = match value.split_once("..") {
        Some((start, end)) => (start.parse().ok()?, end.parse().ok()?),
        None => (0, value.parse().ok()?),
    };
    (start < end).then_some(start..end)
}

pub(super) fn record(view: &ValidatedPreparedView, ctx: &ScenePrepareContext<'_>) {
    let Some(window) = WINDOW.get_or_init(|| {
        let value = std::env::var("RADIANCE_MAIN_DRAW_TRACE").ok()?;
        let window = parse_window(&value);
        if window.is_none() {
            log::warn!(target: LOG_TARGET, "RADIANCE_MAIN_DRAW_TRACE expects a positive view count or START..END");
        }
        window
    }) else {
        return;
    };
    if NEXT_VIEW.load(Ordering::Relaxed) >= window.end
        || !log::log_enabled!(target: LOG_TARGET, log::Level::Info)
    {
        return;
    }
    let sequence = NEXT_VIEW.fetch_add(1, Ordering::Relaxed);
    if window.contains(&sequence) {
        let mut trace = String::new();
        view.write_main_draw_trace(&mut trace, ctx)
            .expect("formatting into a String cannot fail");
        log::info!(target: LOG_TARGET, "view_sequence={sequence}\n{trace}");
    }
}

#[cfg(test)]
mod tests {
    use super::parse_window;

    #[test]
    fn trace_window_accepts_a_count_or_a_nonempty_view_range() {
        assert_eq!(parse_window("3"), Some(0..3));
        assert_eq!(parse_window("20..23"), Some(20..23));
        for invalid in ["", "0", "7..7", "8..3", "..5", "1.."] {
            assert_eq!(parse_window(invalid), None);
        }
    }
}
