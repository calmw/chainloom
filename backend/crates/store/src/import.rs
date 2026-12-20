//! Atomic publication of one validated EVM block.
use anyhow::{Context, Result, ensure};
use chainloom_chain::{Bundle, U256};
use serde_json::Value;
use sqlx::{Connection, PgConnection};

fn bytes(v: &Value) -> Result<Vec<u8>> {
    Ok(chainloom_chain::hex::decode(
        v.as_str()
            .context("missing hex data")?
            .strip_prefix("0x")
            .context("invalid hex")?,
    )?)
}
fn decimal(v: &Value) -> Result<String> {
    Ok(v.as_str()
        .context("missing quantity")?
        .parse::<U256>()?
        .to_string())
}
fn number(v: &Value) -> Result<i64> {
    Ok(decimal(v)?.parse()?)
}
fn optional<T>(v: &Value, read: fn(&Value) -> Result<T>) -> Result<Option<T>> {
    (!v.is_null()).then(|| read(v)).transpose()
}

pub async fn publish(db: &mut PgConnection, b: Bundle, lease: Option<&str>) -> Result<()> {
    let height = i64::try_from(b.header.number)?;
    let hash = b.header.hash.as_slice();
    let mut tx = db.begin().await?;
    let db = &mut *tx;
    let epoch: i64 = sqlx::query_scalar("SELECT epoch FROM chain_state FOR UPDATE")
        .fetch_one(&mut *db)
        .await?;
    if let Some(token) = lease {
        let current:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM missing_ranges WHERE lo=$1 AND epoch=$2 AND lease_token::text=$3 AND lease_until>now())")
 .bind(height).bind(epoch).bind(token).fetch_one(&mut *db).await?;
        ensure!(current, "stale lease");
    }
    let mut block = b.block;
    let transactions = block["transactions"].take();
    let rows = transactions.as_array().context("transactions")?;
    ensure!(rows.len() == b.receipts.len(), "missing receipt");
    let inserted = sqlx::query(include_str!("sql/insert_blocks.sql"))
        .bind(hash)
        .bind(height)
        .bind(b.parent.as_slice())
        .bind(number(&block["timestamp"])? as f64)
        .bind(bytes(&block["miner"])?)
        .bind(decimal(&block["gasLimit"])?)
        .bind(decimal(&block["gasUsed"])?)
        .bind(optional(&block["baseFeePerGas"], decimal)?)
        .bind(number(&block["size"])?)
        .bind(i32::try_from(rows.len())?)
        .bind(bytes(&block["stateRoot"])?)
        .bind(bytes(&block["receiptsRoot"])?)
        .bind(bytes(&block["transactionsRoot"])?)
        .bind(bytes(&block["extraData"])?)
        .bind(&block)
        .execute(&mut *db)
        .await?;
    ensure!(inserted.rows_affected() == 1, "conflicting block contents");
    withdrawals(db, hash, &block).await?;
    let mut events = Vec::new();
    for (i, (t, r)) in rows.iter().zip(b.receipts).enumerate() {
        let pos = i32::try_from(i)?;
        let x = bytes(&t["hash"])?;
        let from = bytes(&t["from"])?;
        let to = optional(&t["to"], bytes)?;
        let contract = optional(&r["contractAddress"], bytes)?;
        sqlx::query(include_str!("sql/insert_addresses.sql"))
            .bind(vec![Some(from.clone()), to.clone(), contract.clone()])
            .execute(&mut *db)
            .await?;
        let mut immutable = t.clone();
        let obj = immutable.as_object_mut().context("transaction")?;
        for key in [
            "blockNumber",
            "blockHash",
            "transactionIndex",
            "blockTimestamp",
        ] {
            obj.remove(key);
        }
        if t.get("maxFeePerGas").is_some_and(|v| !v.is_null()) {
            obj.remove("gasPrice");
        }
        let result = sqlx::query(include_str!("sql/insert_transactions.sql"))
            .bind(&x)
            .bind(&from)
            .bind(&to)
            .bind(decimal(&t["nonce"])?)
            .bind(decimal(&t["value"])?)
            .bind(decimal(&t["gas"])?)
            .bind(i32::try_from(optional(&t["type"], number)?.unwrap_or(0))?)
            .bind(optional(&immutable["gasPrice"], decimal)?)
            .bind(optional(&t["maxFeePerGas"], decimal)?)
            .bind(optional(&t["maxPriorityFeePerGas"], decimal)?)
            .bind(bytes(&t["input"])?)
            .bind(immutable)
            .execute(&mut *db)
            .await?;
        ensure!(result.rows_affected() == 1, "conflicting transaction");
        sqlx::query("INSERT INTO tx_inclusions VALUES ($1,$2,$3) ON CONFLICT DO NOTHING")
            .bind(hash)
            .bind(pos)
            .bind(&x)
            .execute(&mut *db)
            .await?;
        sqlx::query("INSERT INTO canonical_transactions VALUES ($1,$2,$3)")
            .bind(&x)
            .bind(hash)
            .bind(pos)
            .execute(&mut *db)
            .await?;
        sqlx::query(include_str!("sql/insert_receipts.sql"))
            .bind(hash)
            .bind(pos)
            .bind(
                optional(&r["status"], number)?
                    .map(i16::try_from)
                    .transpose()?,
            )
            .bind(if r["status"].is_null() {
                optional(&r["root"], bytes)?
            } else {
                None
            })
            .bind(decimal(&r["gasUsed"])?)
            .bind(decimal(&r["cumulativeGasUsed"])?)
            .bind(optional(&r["effectiveGasPrice"], decimal)?)
            .bind(&contract)
            .bind(bytes(&r["logsBloom"])?)
            .bind(&r)
            .execute(&mut *db)
            .await?;
        for l in r["logs"].as_array().context("logs")? {
            let topics = &l["topics"];
            crate::assets::collect(l, pos, i32::try_from(number(&l["logIndex"])?)?, &mut events);
            sqlx::query(
                "INSERT INTO logs(block_hash,tx_index,log_index,emitter,topic0,topic1,topic2,topic3,data) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING",
            )
            .bind(hash)
            .bind(pos)
            .bind(i32::try_from(number(&l["logIndex"])?)?)
            .bind(bytes(&l["address"])?)
            .bind(optional(&topics[0], bytes)?)
            .bind(optional(&topics[1], bytes)?)
            .bind(optional(&topics[2], bytes)?)
            .bind(optional(&topics[3], bytes)?)
            .bind(bytes(&l["data"])?)
            .execute(&mut *db)
            .await?;
        }
        sqlx::query(include_str!("sql/insert_address_txs.sql"))
            .bind(hash)
            .bind(pos)
            .bind(height)
            .bind(vec![Some(from), to, contract.clone()])
            .execute(&mut *db)
            .await?;
        if let Some(address) = contract {
            sqlx::query(include_str!("sql/insert_jobs.sql"))
                .bind(hash)
                .bind(address)
                .bind(epoch)
                .execute(&mut *db)
                .await?;
        }
    }
    if !rows.is_empty() {
        sqlx::query(include_str!("sql/discover_code.sql"))
            .bind(hash)
            .execute(&mut *db)
            .await?;
    }
    enrich(db, hash, epoch, events, !rows.is_empty()).await?;
    sqlx::query("SELECT publish_height($1,$2,$3)")
        .bind(height)
        .bind(b.parent.as_slice())
        .bind(hash)
        .execute(&mut *db)
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn enrich(
    db: &mut PgConnection,
    hash: &[u8],
    epoch: i64,
    events: Vec<Value>,
    has_txs: bool,
) -> Result<()> {
    if !events.is_empty() {
        sqlx::query(include_str!("sql/assets.sql"))
            .bind(hash)
            .bind(Value::Array(events))
            .bind(epoch)
            .bind(std::env::var("INDEX_TOKEN_BALANCES").as_deref() == Ok("true"))
            .execute(&mut *db)
            .await?;
    }
    let uncles = std::env::var("INDEX_UNCLES").as_deref() == Ok("true");
    let nft = std::env::var("INDEX_NFT_URI").as_deref() == Ok("true");
    if uncles || nft {
        sqlx::query(include_str!("sql/supplements.sql"))
            .bind(hash)
            .bind(epoch)
            .bind(uncles)
            .bind(nft)
            .execute(&mut *db)
            .await?;
    }
    if has_txs {
        sqlx::query("SELECT project_changes($1)")
            .bind(hash)
            .execute(&mut *db)
            .await?;
        if std::env::var("INDEX_STATE_DIFFS").as_deref() == Ok("true") {
            sqlx::query("INSERT INTO jobs(kind,block_hash,object_key,epoch) VALUES('state_changes',$1,$1,$2) ON CONFLICT(kind,block_hash,object_key,handler_version) DO UPDATE SET state='queued',epoch=excluded.epoch,attempts=0,retry_at=now() WHERE jobs.state IN ('dead','done','cancelled')")
                .bind(hash).bind(epoch).execute(&mut *db).await?;
        }
    }
    if has_txs && std::env::var("INDEX_TRACES").as_deref() == Ok("true") {
        sqlx::query("INSERT INTO jobs(kind,block_hash,object_key,epoch) VALUES('trace',$1,$1,$2) ON CONFLICT(kind,block_hash,object_key,handler_version) DO UPDATE SET state='queued',epoch=excluded.epoch,attempts=0,retry_at=now(),lease_token=NULL,lease_until=NULL WHERE jobs.state IN ('cancelled','dead') OR (jobs.state='done' AND NOT EXISTS(SELECT FROM call_traces WHERE block_hash=$1))").bind(hash).bind(epoch).execute(&mut *db).await?;
    }
    let balances = std::env::var("INDEX_NATIVE_BALANCES").as_deref() == Ok("true");
    let tokens = std::env::var("INDEX_ERC20_METADATA").as_deref() == Ok("true");
    if balances || tokens {
        sqlx::query(include_str!("sql/queue_state.sql"))
            .bind(hash)
            .bind(epoch)
            .bind(balances)
            .bind(tokens)
            .execute(&mut *db)
            .await?;
    }

    Ok(())
}

/// Recompute derived facts only. Never advance sync cursors or replace an active lease.
pub async fn replay(pool: &sqlx::PgPool, from: i64, to: i64) -> Result<u64> {
    ensure!(from >= 0 && to >= from, "invalid height interval");
    let mut count = 0;
    for height in (from..=to).rev() {
        let mut tx = pool.begin().await?;
        let epoch: i64 = sqlx::query_scalar("SELECT epoch FROM chain_state FOR UPDATE")
            .fetch_one(&mut *tx)
            .await?;
        let block: Option<(Vec<u8>, bool, Option<Value>)> = sqlx::query_as(
            "SELECT hash,tx_count>0,extra FROM blocks WHERE canonical AND height=$1",
        )
        .bind(height)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((hash, has_txs, extra)) = block {
            if let Some(header) = extra {
                withdrawals(&mut tx, &hash, &header).await?;
            }
            let logs: Vec<(i32, i32, Value)> = sqlx::query_as(include_str!("sql/replay.sql"))
                .bind(&hash)
                .fetch_all(&mut *tx)
                .await?;
            let mut events = Vec::new();
            for (pos, idx, log) in logs {
                crate::assets::collect(&log, pos, idx, &mut events);
            }
            enrich(&mut tx, &hash, epoch, events, has_txs).await?;
            count += 1;
        }
        tx.commit().await?;
    }
    Ok(count)
}

async fn withdrawals(db: &mut PgConnection, hash: &[u8], block: &Value) -> Result<()> {
    // Execution payload amounts are in Gwei. Keep fork facts keyed by block hash.
    for w in block["withdrawals"].as_array().into_iter().flatten() {
        let a = bytes(&w["address"])?;
        sqlx::query("INSERT INTO addresses(address) VALUES($1) ON CONFLICT DO NOTHING")
            .bind(&a)
            .execute(&mut *db)
            .await?;
        sqlx::query("INSERT INTO withdrawals(block_hash,withdrawal_index,validator_index,address,amount_wei) VALUES($1,$2,$3,$4,$5::text::numeric*1000000000) ON CONFLICT DO NOTHING")
        .bind(hash).bind(number(&w["index"])?).bind(number(&w["validatorIndex"])?).bind(a).bind(decimal(&w["amount"])?).execute(&mut *db).await?;
    }
    Ok(())
}
