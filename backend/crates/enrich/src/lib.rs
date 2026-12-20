//! Guards for late results. The store must recheck these under its transaction lock.
use chainloom_chain::BlockRef;
#[derive(Clone, Copy, Debug)]
pub struct JobAnchor {
    pub block: BlockRef,
    pub epoch: u64,
}
impl JobAnchor {
    pub fn is_current(self, canonical: BlockRef, epoch: u64) -> bool {
        self.block == canonical && self.epoch == epoch
    }
}

use anyhow::{Result, ensure};
use chainloom_chain::{Address, B256, ChainIdentity, keccak256};
use chainloom_rpc::{AlloyProvider, ChainProvider};
use sqlx::PgPool;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{sync::Semaphore, task::JoinSet};
use tokio_util::sync::CancellationToken;

mod external;
mod market;
mod trace;
type Lease = (i64, Vec<u8>, Vec<u8>, String, i64, String);
pub async fn run(
    pool: PgPool,
    node: AlloyProvider,
    expected: ChainIdentity,
    stop: CancellationToken,
) -> Result<()> {
    ensure!(
        tokio::time::timeout(Duration::from_secs(15), node.identity()).await?? == expected,
        "wrong RPC chain"
    );
    let sources = Arc::new(external::Sources::new()?);
    let market = Arc::new(market::Market::new()?);
    let node = Arc::new(node);
    let mut next_quote = tokio::time::Instant::now();
    let mut next_history = tokio::time::Instant::now();
    let total = Arc::new(Semaphore::new(16));
    let limits = Arc::new(HashMap::from([
        ("native_balance", Arc::new(Semaphore::new(16))),
        ("token_balance", Arc::new(Semaphore::new(16))),
        ("erc20_metadata", Arc::new(Semaphore::new(8))),
        ("trace", Arc::new(Semaphore::new(2))),
        ("state_changes", Arc::new(Semaphore::new(2))),
        ("nft_metadata", Arc::new(Semaphore::new(4))),
        ("nft_uri", Arc::new(Semaphore::new(4))),
        ("contract_code", Arc::new(Semaphore::new(8))),
        ("uncle", Arc::new(Semaphore::new(4))),
    ]));
    let mut workers = JoinSet::new();
    loop {
        if stop.is_cancelled() {
            workers.shutdown().await;
            return Ok(());
        }
        let valid: Option<bool> = sqlx::query_scalar(
            "SELECT chain_id=$1::text::numeric AND genesis_hash=$2 FROM chain_state",
        )
        .bind(expected.chain_id.to_string())
        .bind(expected.genesis.as_slice())
        .fetch_optional(&pool)
        .await?;
        ensure!(valid != Some(false), "wrong database chain");
        if valid == Some(true) && tokio::time::Instant::now() >= next_quote {
            if sources.rewards(&pool).await.is_err() {
                tracing::warn!("reward config refresh failed");
            }
            let rpc = std::env::var("RPC_URL").ok();
            if market.refresh_spot(&pool, rpc.as_deref()).await.is_err() {
                tracing::warn!("market refresh failed");
            }
            if tokio::time::Instant::now() >= next_history {
                if market.refresh_history(&pool).await.is_err() {
                    tracing::warn!("market history refresh failed");
                }
                next_history = tokio::time::Instant::now() + Duration::from_secs(3600);
            }
            if sources.beacon_status(&pool).await.is_err() {
                tracing::warn!("beacon deposit status refresh failed");
            }
            if let Ok(rpc) = std::env::var("RPC_URL")
                && sources.blobs(&pool, &rpc).await.is_err()
            {
                tracing::warn!("blob body refresh failed");
            }
            next_quote = tokio::time::Instant::now() + Duration::from_secs(300);
        }
        sqlx::query(include_str!("sql/reclaim.sql"))
            .execute(&pool)
            .await?;
        let room = 16usize.saturating_sub(workers.len()).max(1);
        let jobs: Vec<Lease> = if workers.len() < 16 {
            sqlx::query_as(include_str!("sql/claim.sql"))
                .bind(room as i64)
                .fetch_all(&pool)
                .await?
        } else {
            Vec::new()
        };
        if jobs.is_empty() && workers.is_empty() {
            tokio::select! {_=stop.cancelled()=>{workers.shutdown().await; return Ok(())},_=tokio::time::sleep(Duration::from_secs(1))=>continue}
        }
        for job in jobs {
            let (_, hash, _, _, _, kind) = &job;
            ensure!(hash.len() == 32, "invalid contract job");
            let pool = pool.clone();
            let sources = sources.clone();
            let node = node.clone();
            let total = total.clone();
            let kind_limit = limits
                .get(kind.as_str())
                .cloned()
                .unwrap_or_else(|| Arc::new(Semaphore::new(4)));
            workers.spawn(async move {
                let _total = total.acquire_owned().await.ok();
                let _kind = kind_limit.acquire_owned().await.ok();
                process_job(&pool, &sources, &node, job).await
            });
        }
        tokio::select! {
            _ = stop.cancelled() => { workers.shutdown().await; return Ok(()); }
            Some(joined) = workers.join_next() => { joined??; }
            _ = tokio::time::sleep(Duration::from_millis(50)), if !workers.is_empty() => {}
        }
    }
}

async fn process_job(
    pool: &PgPool,
    sources: &external::Sources,
    node: &AlloyProvider,
    (id, hash, key, token, epoch, kind): Lease,
) -> Result<()> {
    let result = tokio::time::timeout(
        Duration::from_secs(25),
        fetch(sources, node, &kind, &key, pool, B256::from_slice(&hash)),
    )
    .await;
    let mut tx = pool.begin().await?;
    // Concurrent workers share this lock. A rewind acquires it exclusively before cancelling jobs.
    sqlx::query("SELECT pg_advisory_xact_lock_shared(220022,1)")
        .execute(&mut *tx)
        .await?;
    let current: i64 = sqlx::query_scalar("SELECT epoch FROM chain_state")
        .fetch_one(&mut *tx)
        .await?;
    if current != epoch {
        tx.rollback().await?;
        return Ok(());
    }
    if let Ok(Ok(code)) = result {
        let claimed = sqlx::query(include_str!("sql/complete.sql"))
            .bind(id)
            .bind(&token)
            .bind(&hash)
            .execute(&mut *tx)
            .await?;
        if claimed.rows_affected() == 1 {
            save(&mut tx, code, &key, &hash).await?;
        }
    } else {
        tracing::warn!(id, kind, "enrichment failed");
        sqlx::query(include_str!("sql/fail.sql"))
            .bind(id)
            .bind(&token)
            .execute(&mut *tx)
            .await?;
        let dead: bool = sqlx::query_scalar("SELECT state='dead' FROM jobs WHERE id=$1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        if dead {
            tracing::error!(id, kind, "enrichment job moved to dead letter");
        }
    }
    tx.commit().await?;
    Ok(())
}

enum Snapshot {
    Changes(Option<serde_json::Value>),
    NftMetadata(Option<String>, Option<String>),
    Uncle(i64, serde_json::Value),
    Document(
        String,
        String,
        Option<serde_json::Value>,
        Option<external::Image>,
    ),
    Trace(serde_json::Value, Vec<serde_json::Value>),
    TokenBalance(Option<chainloom_chain::U256>, chainloom_chain::U256),
    Code(Vec<u8>),
    Balance(chainloom_chain::U256),
    Token(chainloom_rpc::TokenMetadata),
}
async fn fetch(
    sources: &external::Sources,
    node: &AlloyProvider,
    kind: &str,
    key: &[u8],
    pool: &PgPool,
    b: B256,
) -> Result<Snapshot> {
    if kind == "uncle" {
        ensure!(key.len() == 36, "bad uncle key");
        let (height, item) = node
            .uncle(
                b,
                u32::from_be_bytes(key[..4].try_into()?),
                B256::from_slice(&key[4..]),
            )
            .await?;
        return Ok(Snapshot::Uncle(height, item));
    }
    if kind == "nft_uri" {
        use base64::Engine;
        ensure!(key.len() > 21, "bad NFT key");
        let id = std::str::from_utf8(&key[21..])?;
        let uri = node
            .nft_uri(
                Address::from_slice(&key[..20]),
                id.parse()?,
                key[20] == 1,
                b,
            )
            .await?;
        // Do not fetch arbitrary URLs supplied by contracts.
        let mut doc = uri
            .strip_prefix("data:application/json;base64,")
            .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
            .and_then(|v| serde_json::from_slice::<serde_json::Value>(&v).ok())
            .filter(|v| v.is_object() && !v.to_string().contains(r"\u0000"));
        let image = sources.document(&uri, &mut doc).await.unwrap_or(None);
        return Ok(Snapshot::Document(id.to_owned(), uri, doc, image));
    }
    if kind == "nft_metadata" {
        ensure!(key.len() == 21, "invalid NFT key");
        let (name, symbol) = node
            .nft_metadata_at(Address::from_slice(&key[..20]), b)
            .await;
        return Ok(Snapshot::NftMetadata(name, symbol));
    }
    if kind == "state_changes" {
        if std::env::var("INDEX_STATE_DIFFS").as_deref() != Ok("true") {
            return Ok(Snapshot::Changes(None));
        }
        let hashes = sqlx::query_scalar(
            "SELECT tx_hash FROM tx_inclusions WHERE block_hash=$1 ORDER BY tx_index",
        )
        .bind(b.as_slice())
        .fetch_all(pool)
        .await?;
        let exact = match tokio::time::timeout(
            Duration::from_secs(16),
            node.native_changes(b, &hashes),
        )
        .await
        {
            Ok(Ok(changes)) => Some(changes),
            _ => {
                tracing::warn!(block=?b,"state diff unavailable, using indexed transfers and receipts");
                None
            }
        };
        return Ok(Snapshot::Changes(exact));
    }
    if kind == "trace" {
        let hashes = sqlx::query_scalar(
            "SELECT tx_hash FROM tx_inclusions WHERE block_hash=$1 ORDER BY tx_index",
        )
        .bind(b.as_slice())
        .fetch_all(pool)
        .await?;
        let raw = node.trace_block(b, &hashes).await?;
        let rows = trace::flatten(&raw, hashes)?;
        return Ok(Snapshot::Trace(rows, raw));
    }
    if kind == "token_balance" {
        ensure!(key.len() >= 40, "invalid asset key");
        let id = if key.len() > 40 {
            Some(std::str::from_utf8(&key[40..])?.parse()?)
        } else {
            None
        };
        return Ok(Snapshot::TokenBalance(
            id,
            node.token_balance(
                Address::from_slice(&key[..20]),
                Address::from_slice(&key[20..40]),
                id,
                b,
            )
            .await?,
        ));
    }
    ensure!(key.len() == 20, "invalid address");
    let a = Address::from_slice(key);
    Ok(match kind {
        "contract_code" => Snapshot::Code(node.code_at(a, b).await?),
        "native_balance" => Snapshot::Balance(node.balance_at(a, b).await?),
        "erc20_metadata" => Snapshot::Token(node.token_at(a, b).await?),
        _ => anyhow::bail!("unknown job"),
    })
}
async fn save(
    db: &mut sqlx::PgConnection,
    snapshot: Snapshot,
    key: &[u8],
    hash: &[u8],
) -> Result<()> {
    match snapshot {
        Snapshot::Changes(None) => {}
        Snapshot::Changes(Some(exact)) => {
            sqlx::query("SELECT finish_changes($1,$2)")
                .bind(hash)
                .bind(exact)
                .execute(db)
                .await?;
        }
        Snapshot::NftMetadata(name, symbol) => {
            if name.is_some() || symbol.is_some() {
                sqlx::query("INSERT INTO token_snapshots(contract,standard,name,symbol,source_block) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
                    .bind(&key[..20]).bind(if key[20]==1 {"ERC-721"}else{"ERC-1155"})
                    .bind(name).bind(symbol).bind(hash).execute(db).await?;
            }
        }
        Snapshot::Uncle(height, item) => {
            sqlx::query("INSERT INTO uncle_headers VALUES($1,$2,$3,$4,jsonb_set($5,'{timestamp}',to_jsonb(to_timestamp(($5->>'timestamp')::bigint)))) ON CONFLICT DO NOTHING")
    .bind(hash).bind(i32::from_be_bytes(key[..4].try_into()?)).bind(&key[4..]).bind(height).bind(item).execute(db).await?;
        }
        Snapshot::Document(id, uri, doc, image) => {
            sqlx::query("INSERT INTO nft_documents VALUES($1,$2::text::numeric,$3,$4,$5) ON CONFLICT DO NOTHING").bind(&key[..20]).bind(&id).bind(hash).bind(uri).bind(doc).execute(&mut *db).await?;
            if let Some((mime, bytes)) = image {
                sqlx::query("INSERT INTO nft_images VALUES($1,$2::text::numeric,$3,$4,$5) ON CONFLICT DO NOTHING").bind(&key[..20]).bind(id).bind(hash).bind(mime).bind(bytes).execute(db).await?;
            }
        }
        Snapshot::Trace(rows, raw) => {
            sqlx::query("INSERT INTO call_traces SELECT $1,(n-1)::int,entry->'result' FROM jsonb_array_elements($2) WITH ORDINALITY AS x(entry,n) ON CONFLICT DO NOTHING")
                .bind(hash).bind(serde_json::Value::Array(raw)).execute(&mut *db).await?;
            sqlx::query(include_str!("sql/traces.sql"))
                .bind(hash)
                .bind(rows)
                .execute(&mut *db)
                .await?;
        }
        Snapshot::TokenBalance(id, value) => {
            sqlx::query("INSERT INTO balance_snapshots(address,contract,token_id,block_hash,height,value) SELECT $1,$2,$3::text::numeric,hash,height,$5::text::numeric FROM blocks WHERE hash=$4 AND canonical ON CONFLICT DO NOTHING")
 .bind(&key[20..40]).bind(&key[..20]).bind(id.map(|i|i.to_string())).bind(hash).bind(value.to_string()).execute(db).await?;
        }
        Snapshot::Code(code) => {
            sqlx::query("INSERT INTO contract_codes VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING")
                .bind(key)
                .bind(hash)
                .bind(keccak256(&code).as_slice())
                .bind(code)
                .execute(db)
                .await?;
        }
        Snapshot::Balance(amount) => {
            sqlx::query("INSERT INTO balance_snapshots(address,block_hash,height,value) SELECT $1,hash,height,$3::text::numeric FROM blocks WHERE hash=$2 AND canonical ON CONFLICT DO NOTHING")
 .bind(key).bind(hash).bind(amount.to_string()).execute(db).await?;
        }
        Snapshot::Token(t) => {
            sqlx::query("INSERT INTO addresses(address) VALUES ($1) ON CONFLICT DO NOTHING")
                .bind(key)
                .execute(&mut *db)
                .await?;
            sqlx::query("INSERT INTO token_registry(contract) VALUES ($1) ON CONFLICT DO NOTHING")
                .bind(key)
                .execute(&mut *db)
                .await?;
            sqlx::query("INSERT INTO token_snapshots(contract,standard,name,symbol,decimals,total_supply,source_block) VALUES($1,'ERC-20',$2,$3,$4,$5::text::numeric,$6) ON CONFLICT DO NOTHING")
 .bind(key).bind(t.name).bind(t.symbol).bind(i16::from(t.decimals)).bind(t.supply.to_string()).bind(hash).execute(db).await?;
        }
    }
    Ok(())
}
