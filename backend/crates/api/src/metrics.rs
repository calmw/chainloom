//! Process metrics for internal Prometheus scrapes. Labels stay on a fixed set.
use axum::{
    extract::{ConnectInfo, MatchedPath, Request},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use chainloom_query::Queries;
use metrics::{counter, gauge, histogram};
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};
use sqlx::PgPool;
use std::{
    net::{IpAddr, SocketAddr},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const HTTP_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];
#[path = "guard.rs"]
pub(crate) mod guard;
static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();
static CHANNEL_POLL_MS: AtomicU64 = AtomicU64::new(0);

pub fn init() {
    HANDLE.get_or_init(|| {
        PrometheusBuilder::new()
            .set_buckets_for_metric(
                Matcher::Full("chainloom_http_request_duration_seconds".into()),
                HTTP_BUCKETS,
            )
            .expect("http duration buckets")
            .set_buckets_for_metric(
                Matcher::Full("chainloom_db_pool_acquire_seconds".into()),
                HTTP_BUCKETS,
            )
            .expect("pool acquire buckets")
            .install_recorder()
            .expect("prometheus recorder")
    });
}

pub fn spawn_refresh(queries: Option<Queries>) {
    static STARTED: OnceLock<()> = OnceLock::new();
    let Some(queries) = queries else {
        return;
    };
    if STARTED.set(()).is_err() {
        return;
    }
    guard::start();
    tokio::spawn(async move {
        let pool = queries.0.pool().clone();
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            refresh(&pool).await;
            match sqlx::query_as::<_, (i64, i64)>("SELECT files,bytes FROM csv_usage()")
                .fetch_one(&pool)
                .await
            {
                Ok((files, bytes)) => {
                    gauge!("chainloom_csv_files").set(files as f64);
                    gauge!("chainloom_csv_bytes").set(bytes as f64);
                }
                Err(e) => eprintln!("CSV cleanup and metrics failed: {e}"),
            }
        }
    });
}

pub fn mark_channel_poll() {
    CHANNEL_POLL_MS.store(now_ms(), Ordering::Relaxed);
}

pub async fn track(request: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = request.method().as_str().to_owned();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str().to_owned())
        .unwrap_or_else(|| "unmatched".into());
    let response = guard::dispatch(request, next).await;
    if route != "/metrics" {
        let code = response.status().as_u16().to_string();
        let elapsed = started.elapsed().as_secs_f64();
        counter!("chainloom_http_requests_total", "method" => method.clone(), "route" => route.clone(), "code" => code.clone())
            .increment(1);
        histogram!("chainloom_http_request_duration_seconds", "method" => method, "route" => route, "code" => code.clone())
            .record(elapsed);
        if matches!(code.as_str(), "408" | "429" | "503" | "504") {
            counter!("chainloom_http_timeouts_total", "code" => code).increment(1);
        }
    }
    response
}

pub async fn export(request: Request) -> Response {
    if request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|ConnectInfo(addr)| !internal(addr.ip()))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    crate::resources::refresh();
    tokio::join!(
        crate::state_changes::report_cache(),
        crate::proxy::report_cache(),
        crate::v2::report_cache(),
        crate::gaps::report_cache()
    );
    let body = HANDLE
        .get()
        .map(PrometheusHandle::render)
        .unwrap_or_default();
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4",
        )],
        body,
    )
        .into_response()
}

async fn refresh(pool: &PgPool) {
    gauge!("chainloom_db_pool_connections").set(pool.size() as f64);
    gauge!("chainloom_db_pool_idle").set(pool.num_idle() as f64);
    gauge!("chainloom_db_pool_max").set(pool.options().get_max_connections() as f64);
    let acquire = Instant::now();
    match pool.acquire().await {
        Ok(_) => {
            histogram!("chainloom_db_pool_acquire_seconds").record(acquire.elapsed().as_secs_f64());
            gauge!("chainloom_db_up").set(1.0);
        }
        Err(_) => {
            gauge!("chainloom_db_up").set(0.0);
            return;
        }
    }
    match sqlx::query_as::<_, (Option<i64>, Option<i64>, i64)>(
        "SELECT observed_height, live_height, (SELECT coalesce(sum(hi-lo+1),0)::bigint FROM missing_ranges) FROM chain_state",
    )
    .fetch_one(pool)
    .await
    {
        Ok((observed, live, missing)) => {
            let lag = match (observed, live) {
                (Some(observed), Some(live)) => (observed - live).max(0) as f64,
                (Some(observed), None) => observed.max(0) as f64,
                _ => 0.0,
            };
            gauge!("chainloom_index_head_lag").set(lag);
            gauge!("chainloom_index_missing_blocks").set(missing as f64);
        }
        Err(err) => eprintln!("metrics index refresh: {err}"),
    }
    if let Ok(rows) = sqlx::query_as::<_, (String, i64)>(
        "SELECT state, count(*) FROM jobs WHERE state IN ('queued','leased','dead') GROUP BY state",
    )
    .fetch_all(pool)
    .await
    {
        for state in ["queued", "leased", "dead"] {
            let count = rows
                .iter()
                .find(|(name, _)| name == state)
                .map(|(_, count)| *count)
                .unwrap_or(0);
            gauge!("chainloom_jobs", "state" => state).set(count as f64);
        }
    }
    if let Ok(age) = sqlx::query_scalar::<_, Option<f64>>(
        "SELECT extract(epoch FROM now() - min(retry_at)) FROM jobs WHERE state='queued'",
    )
    .fetch_one(pool)
    .await
    {
        gauge!("chainloom_jobs_queued_age_seconds").set(age.unwrap_or(0.0).max(0.0));
    }
    let last = CHANNEL_POLL_MS.load(Ordering::Relaxed);
    gauge!("chainloom_channel_poll_age_seconds").set(if last == 0 {
        0.0
    } else {
        (now_ms().saturating_sub(last) as f64) / 1000.0
    });
}

fn internal(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
