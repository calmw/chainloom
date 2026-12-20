//! Admission and memory hysteresis for a single API process.
use axum::{
    extract::Request,
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use metrics::{counter, gauge};
use std::{
    sync::{
        LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::Semaphore;

fn setting(name: &str, default: u64, min: u64, max: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
        .clamp(min, max)
}

static PAUSED: AtomicBool = AtomicBool::new(false);
static LIMIT: LazyLock<usize> =
    LazyLock::new(|| setting("API_HEAVY_QUERY_CONCURRENCY", 32, 1, 4096) as usize);
static SLOTS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(*LIMIT));

pub fn paused() -> bool {
    PAUSED.load(Ordering::Relaxed)
}

fn next_state(previous: bool, usage: f64, low: f64, high: f64) -> bool {
    usage >= high || (previous && usage > low)
}

pub fn start() {
    let high = setting("CACHE_MEMORY_HIGH_WATERMARK", 80, 2, 100);
    let low = setting("CACHE_MEMORY_LOW_WATERMARK", 65, 1, high - 1);
    let interval = setting("CACHE_MEMORY_SAMPLE_MS", 500, 100, 60000);
    let configured = setting("API_MEMORY_BUDGET_MB", 0, 0, 1 << 30) * 1024 * 1024;
    gauge!("chainloom_heavy_limit").set(*LIMIT as f64);
    gauge!("chainloom_memory_high_ratio").set(high as f64 / 100.);
    gauge!("chainloom_memory_low_ratio").set(low as f64 / 100.);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(interval));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let sample =
                tokio::task::spawn_blocking(move || crate::resources::memory_sample(configured))
                    .await
                    .ok()
                    .flatten();
            gauge!("chainloom_memory_sample_available").set(u8::from(sample.is_some()) as f64);
            if let Some((used, limit)) = sample {
                let ratio = used as f64 / limit as f64;
                let pause = next_state(paused(), ratio * 100., low as f64, high as f64);
                PAUSED.store(pause, Ordering::Relaxed);
                gauge!("chainloom_memory_budget_bytes").set(limit as f64);
                gauge!("chainloom_memory_sample_bytes").set(used as f64);
                gauge!("chainloom_memory_usage_ratio").set(ratio);
                gauge!("chainloom_cache_admission_paused").set(u8::from(pause) as f64);
            }
        }
    });
}

fn heavy(path: &str) -> bool {
    let path = path.trim_end_matches('/');
    matches!(
        path,
        "/api"
            | "/graphql"
            | "/api/v1/graphql"
            | "/downloadFile"
            | "/api/eth-rpc"
            | "/api/v2/advanced-filters"
            | "/api/v2/search"
            | "/api/v2/transactions"
            | "/api/v2/token-transfers"
    ) || path.ends_with("/csv")
        || path.ends_with("/state-changes")
        || path.ends_with("/raw-trace")
        || path.ends_with("/internal-transactions")
        || path.ends_with("/holders")
        || path.ends_with("/transactions")
        || path.ends_with("/token-transfers")
        || path.ends_with("/logs")
}

struct Active;
impl Drop for Active {
    fn drop(&mut self) {
        gauge!("chainloom_heavy_active").decrement(1.0);
    }
}

pub async fn dispatch(request: Request, next: Next) -> Response {
    if !heavy(request.uri().path()) {
        return next.run(request).await;
    }
    let Ok(_permit) = SLOTS.try_acquire() else {
        counter!("chainloom_heavy_rejected_total").increment(1);
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "1")]).into_response();
    };
    gauge!("chainloom_heavy_active").increment(1.0);
    let _active = Active;
    next.run(request).await
}

#[test]
fn hysteresis_and_routes() {
    assert!(next_state(false, 80., 65., 80.));
    assert!(next_state(true, 70., 65., 80.));
    assert!(!next_state(true, 65., 65., 80.));
    assert!(!next_state(false, 70., 65., 80.));
    assert!(heavy("/api/v2/advanced-filters/csv/"));
    assert!(!heavy("/health/live"));
    assert!(!heavy("/metrics"));
}
