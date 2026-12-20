//! Only this task owns the database session. Fetchers never hold DB connections.
use super::*;
use anyhow::{Context, Result, ensure};
use chainloom_chain::Bundle;
use chainloom_rpc::AlloyProvider;
use chainloom_store::import::publish;
use futures_util::{StreamExt, stream};
use sqlx::{Connection, PgConnection};
use std::{sync::Arc, time::Duration};
use tokio::{sync::mpsc, task::JoinSet, time::timeout};
use tokio_util::sync::CancellationToken;

const RPC_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REORG: i64 = 128;
type Delivery = (i64, String, Result<Bundle>);

async fn init(db: &mut PgConnection, id: ChainIdentity, start: i64) -> Result<()> {
    let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(73491281)")
        .fetch_one(&mut *db)
        .await?;
    ensure!(acquired, "another indexer owns this chain");
    sqlx::query("INSERT INTO chain_state(chain_id,genesis_hash,start_height) VALUES($1::text::numeric,$2,$3) ON CONFLICT DO NOTHING")
 .bind(id.chain_id.to_string()).bind(id.genesis.as_slice()).bind(start).execute(&mut *db).await?;
    let valid:bool=sqlx::query_scalar("SELECT chain_id=$1::text::numeric AND genesis_hash=$2 AND start_height=$3 FROM chain_state")
 .bind(id.chain_id.to_string()).bind(id.genesis.as_slice()).bind(start).fetch_one(&mut *db).await?;
    ensure!(valid, "database chain or start height mismatch");
    // Exclusive session acquired. Invalidate leases from the previous process immediately.
    sqlx::query(
        "UPDATE missing_ranges SET lease_token=NULL,lease_until=NULL WHERE lease_token IS NOT NULL",
    )
    .execute(db)
    .await?;
    Ok(())
}

async fn reconcile(
    db: &mut PgConnection,
    node: &AlloyProvider,
    head: BlockRef,
    start: i64,
) -> Result<()> {
    let n = i64::try_from(head.number)?;
    ensure!(n >= start && n < i64::MAX, "invalid latest height");
    let (live, old): (Option<i64>, Option<i64>) =
        sqlx::query_as("SELECT live_height,observed_height FROM chain_state")
            .fetch_one(&mut *db)
            .await?;
    if let Some(top) = live {
        if n < top {
            tracing::warn!(n, top, "node behind indexed tip; keeping committed head");
            return Ok(());
        }
        let local:Vec<(i64,Vec<u8>)>=sqlx::query_as("SELECT height,hash FROM blocks WHERE canonical AND height BETWEEN $1 AND $2 ORDER BY height DESC")
 .bind(top-MAX_REORG).bind(top).fetch_all(&mut *db).await?;
        let mut ancestor = None;
        for (h, hash) in local {
            let remote = if h == n {
                head
            } else {
                match timeout(RPC_TIMEOUT, node.at(h as u64)).await {
                    Ok(Ok(remote)) => remote,
                    _ => {
                        tracing::warn!(height = h, "reorg probe unavailable; retrying later");
                        return Ok(());
                    }
                }
            };
            if remote.hash.as_slice() == hash {
                ancestor = Some(h);
                break;
            }
        }
        let common =
            ancestor.context("no trusted ancestor within reorg limit; stop and inspect node")?;
        if common < top {
            match timeout(RPC_TIMEOUT, node.at(head.number)).await {
                Ok(Ok(view)) if view == head => {}
                _ => {
                    tracing::warn!("unstable reorg view; retrying later");
                    return Ok(());
                }
            }
            tracing::warn!(top, common, "rewinding branch");
            sqlx::query("SELECT rewind_chain($1)")
                .bind(common)
                .execute(&mut *db)
                .await?;
        }
    }
    let mut tx = db.begin().await?;
    let previous: Option<i64> =
        sqlx::query_scalar("SELECT observed_height FROM chain_state FOR UPDATE")
            .fetch_one(&mut *tx)
            .await?;
    if previous.is_none_or(|h| n > h) {
        // Reserve the new tip separately. A previous unfilled tip becomes Catchup work.
        sqlx::query("UPDATE missing_ranges SET priority=1 WHERE priority=0")
            .execute(&mut *tx)
            .await?;
        let lo = previous.map_or(start, |p| p + 1);
        if lo < n {
            sqlx::query("INSERT INTO missing_ranges(lo,hi,priority,epoch) SELECT $1,$2,$3,epoch FROM chain_state")
 .bind(lo).bind(n-1).bind(if old.is_some(){1i16}else{2}).execute(&mut *tx).await?;
        }
        sqlx::query("INSERT INTO missing_ranges(lo,hi,priority,epoch) SELECT $1,$1,0,epoch FROM chain_state").bind(n).execute(&mut *tx).await?;
    }
    if previous.is_some_and(|p| p > n) {
        tracing::warn!(n, previous, "observed head ahead of node; skipping round");
        tx.rollback().await?;
        return Ok(());
    }
    sqlx::query("UPDATE chain_state SET observed_height=$1,observed_hash=$2,updated_at=now()")
        .bind(n)
        .bind(head.hash.as_slice())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn claim(db: &mut PgConnection, fair: bool) -> Result<Option<(RangeInclusive<u64>, String)>> {
    let mut tx = db.begin().await?;
    let row: Option<(i64, i64, String)> =
        sqlx::query_as(include_str!("sql/select_missing_ranges.sql"))
            .bind(fair)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((lo, hi, token)) = row else {
        tx.rollback().await?;
        return Ok(None);
    };
    let range = batches(lo as u64..=hi as u64, NonZeroU64::new(10).unwrap())
        .next()
        .context("invalid range")?;
    let lower = *range.start() as i64;
    // Split the leased slice into independently retryable heights.
    let (priority, epoch, attempts): (i16, i64, i32) =
        sqlx::query_as("DELETE FROM missing_ranges WHERE lo=$1 RETURNING priority,epoch,attempts")
            .bind(lo)
            .fetch_one(&mut *tx)
            .await?;
    if lo < lower {
        sqlx::query("INSERT INTO missing_ranges(lo,hi,priority,epoch) VALUES($1,$2,$3,$4)")
            .bind(lo)
            .bind(lower - 1)
            .bind(priority)
            .bind(epoch)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(include_str!("sql/reserve_batch.sql"))
        .bind(lower)
        .bind(hi)
        .bind(priority)
        .bind(epoch)
        .bind(attempts)
        .bind(&token)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some((range, token)))
}

async fn deliver(db: &mut PgConnection, (height, token, result): Delivery) -> Result<()> {
    let outcome = match result {
        Ok(bundle) => publish(db, bundle, Some(&token)).await,
        Err(err) => Err(err),
    };
    if let Err(err) = outcome {
        tracing::warn!(height,%err,"catchup failed");
        sqlx::query(include_str!("sql/update_missing_ranges.sql"))
            .bind(height)
            .bind(token)
            .execute(db)
            .await?;
    }
    Ok(())
}

async fn fetch(node: &AlloyProvider, h: u64) -> Result<Bundle> {
    let b = node.fetch(h).await?;
    ensure!(
        node.at(h).await? == b.header,
        "chain changed while fetching"
    );
    Ok(b)
}

async fn tick(db: &mut PgConnection, node: &AlloyProvider, start: i64) -> Result<()> {
    let Ok(Ok(head)) = timeout(RPC_TIMEOUT, node.head()).await else {
        tracing::warn!("latest header unavailable, retrying on next poll");
        return Ok(());
    };
    sync_head(db, node, start, head).await
}

async fn sync_head(
    db: &mut PgConnection,
    node: &AlloyProvider,
    start: i64,
    head: BlockRef,
) -> Result<()> {
    reconcile(db, node, head, start).await?;
    let live: Option<i64> = sqlx::query_scalar("SELECT live_height FROM chain_state")
        .fetch_one(&mut *db)
        .await?;
    if live != Some(head.number as i64) {
        match timeout(RPC_TIMEOUT, fetch(node, head.number)).await {
            Ok(Ok(b)) if b.header == head => {
                publish(db, b, None).await?;
                tracing::info!(height = head.number, "published head");
            }
            _ => tracing::warn!(height = head.number, "head unavailable; retrying"),
        }
    }
    Ok(())
}

pub async fn run(
    provider: AlloyProvider,
    id: ChainIdentity,
    url: String,
    start: i64,
    stop: CancellationToken,
) -> Result<()> {
    let mut node = Arc::new(provider);
    let first = timeout(RPC_TIMEOUT, realtime_start(node.as_ref(), id)).await??;
    ensure!(
        start >= 0 && first.number >= start as u64,
        "invalid start height"
    );
    let mut db = PgConnection::connect(&url).await?;
    init(&mut db, id, start).await?;
    let (sender, mut results) = mpsc::channel::<Delivery>(16);
    let mut workers = JoinSet::new();
    let mut timer = tokio::time::interval(Duration::from_secs(2));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Publish the startup head before any historical work is dispatched.
    timer.tick().await;
    sync_head(&mut db, &node, start, first).await?;
    let mut audit = tokio::time::interval(Duration::from_secs(60));
    audit.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut pending = JoinSet::new();
    if std::env::var("INDEX_PENDING").as_deref() == Ok("true") {
        let rpc = node.clone();
        pending.spawn(async move{
            loop {
                if let Ok(Ok(items))=timeout(Duration::from_secs(5),rpc.pending()).await{
                    let write=async {
                        let mut conn=PgConnection::connect(&url).await?;
                        sqlx::query("INSERT INTO pending_payload(items) VALUES($1) ON CONFLICT(singleton) DO UPDATE SET items=excluded.items,observed_at=now()").bind(items).execute(&mut conn).await
                    };
                    if !matches!(timeout(Duration::from_secs(5),write).await,Ok(Ok(_))){tracing::warn!("pending snapshot write failed");}
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }
    let mut turn = 0u64;
    let mut rpc_failures = 0u32;
    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = timer.tick() => {
                match timeout(RPC_TIMEOUT, node.head()).await {
                    Ok(Ok(_)) => rpc_failures = 0,
                    _ => {
                        rpc_failures += 1;
                        if rpc_failures >= 3
                            && let Ok(url) = std::env::var("FALLBACK_RPC_URL")
                            && let Ok(fallback) = AlloyProvider::http(&url)
                            && matches!(timeout(RPC_TIMEOUT, fallback.identity()).await, Ok(Ok(found)) if found == id)
                        {
                            tracing::warn!("switching to identity-checked fallback RPC");
                            node = Arc::new(fallback);
                            rpc_failures = 0;
                        }
                    }
                }
                if let Err(err) = tick(&mut db, &node, start).await {
                    tracing::error!(%err, "indexer tick failed; keeping process alive");
                }
            }
            _ = audit.tick() => {
                sqlx::query(include_str!("repair.sql")).execute(&mut db).await?;
            }
            Some(item) = results.recv() => deliver(&mut db, item).await?,
            Some(joined) = workers.join_next() => joined?,
        }
        while workers.len() < 4 {
            let Some((range, token)) = claim(&mut db, turn % 10 == 9).await? else {
                break;
            };
            turn += 1;
            let node = node.clone();
            let tx = sender.clone();
            workers.spawn(async move {
                let mut ordered = stream::iter(range)
                    .map(|h| {
                        let node = node.clone();
                        async move {
                            (
                                h,
                                timeout(RPC_TIMEOUT, fetch(&node, h))
                                    .await
                                    .unwrap_or_else(|e| Err(e.into())),
                            )
                        }
                    })
                    .buffered(4);
                while let Some((h, r)) = ordered.next().await {
                    if tx.send((h as i64, token.clone(), r)).await.is_err() {
                        break;
                    }
                }
            });
        }
    }
    pending.shutdown().await;
    workers.shutdown().await;
    db.close().await?;
    Ok(())
}
