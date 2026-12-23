//! Live-feed coalescing probe: does the quiet-period debounce starve
//! under a continuous event stream?
//!
//! Production context: `wf-tui/src/live.rs` `run_feed` coalesces burst
//! events with a 300ms quiet window — after each event it waits up to
//! `COALESCE_WINDOW` for the *next* frame, resetting the budget on every
//! arrival, and only then forwards the accumulated invalidation. There
//! is no maximum total wait, so events arriving faster than the window
//! can postpone the invalidation indefinitely while the stream is busy.
//! `run_feed` is private and needs an SSE server, so this probe replays
//! its exact algorithm over a synthetic timeline (same constants, same
//! loop shape; see the two functions below) beside a "first event +
//! maximum wait" variant.
//!
//! Synthetic timeline only; no server, no real time passes.
//!
//! Run with:
//! ```sh
//! cargo run -p wf-cli-demo --example tui_live_coalesce_probe
//! ```
//!
//! Verdict rule: in the continuous scenario the production replica
//! flushing only at stream end (or not at all before it) confirms
//! starvation; in the burst-then-quiet scenario both variants must
//! flush within one window of the last event.

/// Production quiet window (`live.rs` `COALESCE_WINDOW`).
const COALESCE_MS: u64 = 300;
/// Proposed upper bound for the alternative variant.
const MAX_WAIT_MS: u64 = 1_000;

/// One synthetic event arrival time (ms since scenario start).
struct Scenario {
    name: &'static str,
    events: Vec<u64>,
}

/// Continuous load: an event every 100ms for 6 seconds.
fn continuous() -> Scenario {
    Scenario {
        name: "continuous 100ms interval, 6s stream",
        events: (0..=60).map(|i| i * 100).collect(),
    }
}

/// Burst then quiet: 20 events at 50ms, then silence (flush must follow).
fn burst_then_quiet() -> Scenario {
    Scenario {
        name: "20 events at 50ms, then quiet",
        events: (0..20).map(|i| i * 50).collect(),
    }
}

/// Replica of the production loop: after an event, keep consuming while
/// the gap to the next event stays under the quiet window; flush only
/// when a full quiet window elapses without arrivals.
fn flush_times_production(events: &[u64]) -> Vec<u64> {
    let mut flushes = Vec::new();
    let mut index = 0;
    while index < events.len() {
        // First event of a batch.
        let mut last = events[index];
        index += 1;
        // Inner coalesce loop, timeout reset per arrival (production).
        while index < events.len() && events[index] - last < COALESCE_MS {
            last = events[index];
            index += 1;
        }
        flushes.push(last + COALESCE_MS);
    }
    flushes
}

/// Alternative: flush at the earlier of (quiet window elapsed) and
/// (first event + maximum wait).
fn flush_times_bounded(events: &[u64]) -> Vec<u64> {
    let mut flushes = Vec::new();
    let mut index = 0;
    while index < events.len() {
        let first = events[index];
        let mut last = first;
        index += 1;
        while index < events.len()
            && events[index] - last < COALESCE_MS
            && events[index] - first < MAX_WAIT_MS
        {
            last = events[index];
            index += 1;
        }
        flushes.push((last + COALESCE_MS).min(first + MAX_WAIT_MS));
    }
    flushes
}

fn report(scenario: &Scenario) {
    let production = flush_times_production(&scenario.events);
    let bounded = flush_times_bounded(&scenario.events);
    let stream_end = scenario.events.last().copied().unwrap_or(0) + COALESCE_MS;
    println!("--- {}", scenario.name);
    println!(
        "  production replica : {} flush(es) at {production:?}ms",
        production.len()
    );
    println!(
        "  bounded variant    : {} flush(es) at {bounded:?}ms",
        bounded.len()
    );
    let first_production = production.first().copied().unwrap_or(u64::MAX);
    println!(
        "  first flush after start: production {}ms, bounded {:?}ms (stream would end at {stream_end}ms)",
        first_production,
        bounded.first(),
    );
}

fn main() {
    println!("live coalesce probe (synthetic timeline, algorithm replica of live.rs)");
    println!("quiet window: {COALESCE_MS}ms, bounded variant max wait: {MAX_WAIT_MS}ms");
    report(&continuous());
    report(&burst_then_quiet());
    println!("verdict rule: continuous scenario flushing only at stream end confirms starvation");
}
