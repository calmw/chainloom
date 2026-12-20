//! One chain per API process. Recheck canonical inclusion and append-only
//! enrichment progress even on hits; never key a cached page by tx hash alone.
use crate::v2::db;
use axum::http::StatusCode;
use moka::future::Cache;
use serde_json::Value;
use sqlx::PgPool;
use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

type Key = (Vec<u8>, i32, bool, i64, i64, i64, i64);
type Pages = Cache<Key, Arc<Value>>;

fn setting(name: &str, default: u64, max: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
        .min(max)
}
static PAGES: LazyLock<Option<Pages>> = LazyLock::new(|| {
    let mb = setting("STATE_CHANGES_CACHE_MAX_MB", 128, 4096);
    let ttl = setting("STATE_CHANGES_CACHE_TTL_SECONDS", 30, 1800);
    if mb == 0 || ttl == 0 || std::env::var("STATE_CHANGES_CACHE_ENABLED").as_deref() == Ok("false")
    {
        return None;
    }
    Some(
        Cache::builder()
            .max_capacity(mb * 1024 * 1024)
            .weigher(|_: &Key, v: &Arc<Value>| {
                (v.to_string().len() * 4 + 512).min(u32::MAX as usize) as u32
            })
            .time_to_live(Duration::from_secs(ttl))
            .build(),
    )
});

pub async fn page(pool: &PgPool, hash: &[u8], limit: i64, skip: i64) -> Result<Value, StatusCode> {
    let key: Key = sqlx::query_as(
        "SELECT c.block_hash,c.tx_index,coalesce(p.exact_coin,false),
        (SELECT count(*) FROM call_traces WHERE block_hash=c.block_hash),
        (SELECT count(*) FROM balance_snapshots WHERE block_hash=c.block_hash),
        $2::bigint,$3::bigint FROM canonical_transactions c
        LEFT JOIN state_change_blocks p USING(block_hash) WHERE c.tx_hash=$1",
    )
    .bind(hash)
    .bind(limit)
    .bind(skip)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or(StatusCode::NOT_FOUND)?;
    let load = async {
        sqlx::query_scalar::<_, Value>(include_str!("sql/state_changes.sql"))
            .bind(&key.0)
            .bind(limit)
            .bind(skip)
            .bind(key.1)
            .bind(key.2)
            .bind(std::env::var("STATE_CHANGES_MINER_TIPS").as_deref() != Ok("false"))
            .fetch_one(pool)
            .await
            .map(Arc::new)
            .map_err(db)
    };
    let Some(cache) = PAGES.as_ref() else {
        return Ok(Arc::unwrap_or_clone(load.await?));
    };
    let value = cache
        .try_get_with(key.clone(), load)
        .await
        .map_err(|e| *e)?;
    if (!key.2 && key.3 == 0)
        || value["items"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|r| r["balance_after"].is_null() && r["is_miner"] != true)
        })
    {
        cache.invalidate(&key).await;
    }
    Ok(Arc::unwrap_or_clone(value))
}
