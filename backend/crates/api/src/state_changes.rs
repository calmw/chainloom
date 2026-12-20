//! One chain per API process. Recheck canonical inclusion and transactional
//! block revisions even on hits; never key a cached page by tx hash alone.
use crate::v2::db;
use axum::http::StatusCode;
use moka::future::Cache;
use serde_json::Value;
use sqlx::PgPool;
use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

#[derive(Clone, Debug, Hash, PartialEq, Eq, sqlx::FromRow)]
struct Key {
    block_hash: Vec<u8>,
    tx_index: i32,
    exact: bool,
    revision: i64,
    parent_revision: i64,
    page_size: i64,
    page_offset: i64,
    traced: bool,
    parent_hash: Option<Vec<u8>>,
}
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
        "SELECT c.block_hash,c.tx_index,coalesce(p.exact_coin,false) AS exact,
        coalesce((SELECT revision FROM state_versions WHERE block_hash=c.block_hash),0) AS revision,
        coalesce((SELECT revision FROM state_versions WHERE block_hash=parent.hash),0) AS parent_revision,
        $2::bigint AS page_size,$3::bigint AS page_offset,
        b.tx_count=(SELECT count(*) FROM call_traces WHERE block_hash=c.block_hash) AS traced,parent.hash AS parent_hash
        FROM canonical_transactions c JOIN blocks b ON b.hash=c.block_hash AND b.canonical
        LEFT JOIN blocks parent ON parent.hash=b.parent_hash AND parent.canonical AND parent.height=b.height-1
        LEFT JOIN state_change_blocks p ON p.block_hash=c.block_hash WHERE c.tx_hash=$1",
    )
    .bind(hash)
    .bind(limit)
    .bind(skip)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or(StatusCode::NOT_FOUND)?;
    let load = async {
        let mut result = sqlx::query_scalar::<_, Value>(include_str!("sql/state_changes.sql"))
            .bind(&key.block_hash)
            .bind(limit)
            .bind(skip)
            .bind(key.tx_index)
            .bind(key.exact)
            .bind(std::env::var("STATE_CHANGES_MINER_TIPS").as_deref() != Ok("false"))
            .bind(key.traced)
            .bind(&key.parent_hash)
            .fetch_one(pool)
            .await
            .map_err(db)?;
        // Consume internal job keys here; never expose them to the client.
        let missing = result.as_object_mut().and_then(|o| o.remove("missing"));
        if let Some(keys @ Value::Array(_)) = missing {
            // This may be a read-only replica. A failed enqueue should not hide known deltas.
            let enqueue = sqlx::query("SELECT request_balances($1,$2,$3)")
                .bind(&key.block_hash)
                .bind(key.tx_index)
                .bind(keys)
                .execute(pool);
            match tokio::time::timeout(Duration::from_millis(250), enqueue).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => eprintln!("state balance enqueue failed: {e}"),
                Err(_) => eprintln!("state balance enqueue timed out"),
            }
        }
        Ok::<_, StatusCode>(Arc::new(result))
    };
    let Some(cache) = PAGES.as_ref() else {
        return Ok(Arc::unwrap_or_clone(load.await?));
    };
    let value = cache
        .try_get_with(key.clone(), load)
        .await
        .map_err(|e| *e)?;
    if (!key.exact && !key.traced)
        || value["items"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|r| r["balance_after"].is_null() && r["is_miner"] != true)
        })
    {
        cache.invalidate(&key).await;
    }
    Ok(Arc::unwrap_or_clone(value))
}
