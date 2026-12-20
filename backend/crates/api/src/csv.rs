//! CSV exports use official column templates and date-to-block bounds.
use crate::v2::{self, Params};
use serde_json::Value as V;
use sqlx::PgPool;

pub async fn load(pool: &PgPool, path: &str, params: &Params) -> Result<V, v2::ErrCode> {
    let route = path
        .trim_end_matches("/csv")
        .trim_end_matches('/')
        .split('/')
        .collect::<Vec<_>>();
    let (from_block, to_block) = block_range(pool, params).await?;
    let items: Vec<V> = match route.as_slice() {
        ["addresses", hash, "transactions"] => {
            let address = v2::bytes(hash, 20)?;
            let filter = params.get("filter").map(String::as_str).unwrap_or("");
            if !matches!(filter, "" | "to" | "from") {
                return Err(v2::invalid());
            }
            sqlx::query_scalar(
                "SELECT item FROM explorer_txs x WHERE EXISTS (SELECT FROM address_txs a WHERE a.address=$1 AND a.block_hash=x.block_hash AND a.tx_index=x.tx_index) AND ($2::bigint IS NULL OR x.height>=$2) AND ($3::bigint IS NULL OR x.height<=$3) AND CASE $4 WHEN 'to' THEN x.to_address=$1 WHEN 'from' THEN x.from_address=$1 ELSE true END ORDER BY x.height DESC, x.tx_index DESC LIMIT 10000",
            )
            .bind(address)
            .bind(from_block)
            .bind(to_block)
            .bind(filter)
            .fetch_all(pool)
            .await
            .map_err(v2::db)?
        }
        ["addresses", hash, "internal-transactions"] => {
            let address = v2::bytes(hash, 20)?;
            let filter = params.get("filter").map(String::as_str).unwrap_or("");
            sqlx::query_scalar(
                "SELECT item FROM explorer_internal WHERE ($1::bytea IS NULL OR from_address=$1 OR to_address=$1) AND ($2::bigint IS NULL OR height>=$2) AND ($3::bigint IS NULL OR height<=$3) AND ($4='' OR ($4='from' AND from_address=$1) OR ($4='to' AND to_address=$1)) ORDER BY height DESC, tx_index DESC, trace_index DESC LIMIT 10000",
            )
            .bind(address)
            .bind(from_block)
            .bind(to_block)
            .bind(filter)
            .fetch_all(pool)
            .await
            .map_err(v2::db)?
        }
        ["addresses", hash, "token-transfers"] => {
            let address = v2::bytes(hash, 20)?;
            sqlx::query_scalar(
                "SELECT item FROM explorer_transfers WHERE (sender=$1 OR recipient=$1) AND ($2::bigint IS NULL OR height>=$2) AND ($3::bigint IS NULL OR height<=$3) ORDER BY height DESC, tx_index DESC, log_index DESC, batch_index DESC LIMIT 10000",
            )
            .bind(address)
            .bind(from_block)
            .bind(to_block)
            .fetch_all(pool)
            .await
            .map_err(v2::db)?
        }
        ["addresses", hash, "logs"] => {
            let address = v2::bytes(hash, 20)?;
            sqlx::query_scalar(
                "SELECT item FROM explorer_logs WHERE emitter=$1 AND ($2::bigint IS NULL OR height>=$2) AND ($3::bigint IS NULL OR height<=$3) ORDER BY height DESC, tx_index DESC, log_index DESC LIMIT 10000",
            )
            .bind(address)
            .bind(from_block)
            .bind(to_block)
            .fetch_all(pool)
            .await
            .map_err(v2::db)?
        }
        ["tokens", hash, "transfers"] => {
            let address = v2::bytes(hash, 20)?;
            sqlx::query_scalar(
                "SELECT item FROM explorer_transfers WHERE contract=$1 AND ($2::bigint IS NULL OR height>=$2) AND ($3::bigint IS NULL OR height<=$3) ORDER BY height DESC, tx_index DESC, log_index DESC, batch_index DESC LIMIT 10000",
            )
            .bind(address)
            .bind(from_block)
            .bind(to_block)
            .fetch_all(pool)
            .await
            .map_err(v2::db)?
        }
        ["tokens", hash, "holders"] => {
            let address = v2::bytes(hash, 20)?;
            sqlx::query_scalar(
                "SELECT jsonb_build_object('address',cl_address(address),'value',value::text,'token_id',token_id::text) FROM current_balances WHERE contract=$1 AND value>0 ORDER BY value DESC, address LIMIT 10000",
            )
            .bind(address)
            .fetch_all(pool)
            .await
            .map_err(v2::db)?
        }
        ["advanced-filters"] => {
            let mut filters = params.clone();
            if !filters.contains_key("age_from")
                && let Some(height) = from_block
            {
                let ts: Option<String> = sqlx::query_scalar(
                    "SELECT timestamp::text FROM blocks WHERE canonical AND height>=$1 ORDER BY height LIMIT 1",
                )
                .bind(height)
                .fetch_optional(pool)
                .await
                .map_err(v2::db)?;
                if let Some(ts) = ts {
                    filters.insert("age_from".into(), ts);
                }
            }
            if !filters.contains_key("age_to")
                && let Some(height) = to_block
            {
                let ts: Option<String> = sqlx::query_scalar(
                    "SELECT timestamp::text FROM blocks WHERE canonical AND height<=$1 ORDER BY height DESC LIMIT 1",
                )
                .bind(height)
                .fetch_optional(pool)
                .await
                .map_err(v2::db)?;
                if let Some(ts) = ts {
                    filters.insert("age_to".into(), ts);
                }
            }
            v2::advanced_items(pool, &filters, 10000).await?
        }
        _ => return Err(axum::http::StatusCode::NOT_FOUND),
    };
    Ok(serde_json::json!({"items": items}))
}

pub fn body(path: &str, data: &V) -> String {
    let route = path
        .trim_end_matches("/csv")
        .trim_end_matches('/')
        .split('/')
        .collect::<Vec<_>>();
    let rows = data["items"].as_array().cloned().unwrap_or_default();
    let (headers, mapped): (Vec<&str>, Vec<Vec<String>>) = match route.as_slice() {
        ["addresses", _, "transactions"] => (
            vec![
                "TxHash",
                "BlockNumber",
                "UnixTimestamp",
                "FromAddress",
                "ToAddress",
                "ContractAddress",
                "Type",
                "Value",
                "Fee",
                "Status",
                "ErrCode",
                "CurrentPrice",
                "TxDateOpeningPrice",
                "TxDateClosingPrice",
                "MethodName",
            ],
            rows.iter().map(tx_row).collect(),
        ),
        ["addresses", _, "internal-transactions"] => (
            vec![
                "TxHash",
                "Index",
                "BlockNumber",
                "TxIndex",
                "UnixTimestamp",
                "FromAddress",
                "ToAddress",
                "ContractAddress",
                "Type",
                "CallType",
                "Gas",
                "GasUsed",
                "Value",
                "Input",
                "Output",
                "ErrCode",
                "Fee",
            ],
            rows.iter().map(internal_row).collect(),
        ),
        ["addresses", _, "token-transfers"] | ["tokens", _, "transfers"] => (
            vec![
                "TxHash",
                "BlockNumber",
                "UnixTimestamp",
                "FromAddress",
                "ToAddress",
                "TokenContractAddress",
                "Type",
                "TokenDecimals",
                "TokenSymbol",
                "TokensTransferred",
                "UIMultiplier",
                "TransactionFee",
                "Status",
                "ErrCode",
            ],
            rows.iter().map(transfer_row).collect(),
        ),
        ["addresses", _, "logs"] => (
            vec![
                "TxHash",
                "Index",
                "BlockNumber",
                "BlockHash",
                "ContractAddress",
                "Data",
                "FirstTopic",
                "SecondTopic",
                "ThirdTopic",
                "FourthTopic",
            ],
            rows.iter().map(log_row).collect(),
        ),
        ["tokens", _, "holders"] => (
            vec!["HolderAddress", "Balance"],
            rows.iter()
                .map(|row| vec![text(&row["address"]["hash"]), text(&row["value"])])
                .collect(),
        ),
        ["advanced-filters"] => (
            vec![
                "TxHash",
                "Type",
                "MethodId",
                "UtcTimestamp",
                "FromAddress",
                "ToAddress",
                "CreatedContractAddress",
                "Value",
                "TokenContractAddressHash",
                "TokenDecimals",
                "TokenSymbol",
                "TokenValue",
                "TokenID",
                "BlockNumber",
                "Fee",
                "CurrentPrice",
                "TxDateOpeningPrice",
                "TxDateClosingPrice",
            ],
            rows.iter().map(filter_row).collect(),
        ),
        _ => (Vec::new(), Vec::new()),
    };
    let mut out = String::new();
    if headers.is_empty() {
        return out;
    }
    out.push_str(&headers.join(","));
    out.push_str("\r\n");
    for row in mapped {
        let fields = row
            .into_iter()
            .map(|mut s| {
                if s.trim_start().starts_with(['=', '+', '-', '@']) {
                    s.insert(0, '\'');
                }
                format!("\"{}\"", s.replace('"', "\"\""))
            })
            .collect::<Vec<_>>();
        out.push_str(&fields.join(","));
        out.push_str("\r\n");
    }
    out
}

async fn block_range(
    pool: &PgPool,
    params: &Params,
) -> Result<(Option<i64>, Option<i64>), v2::ErrCode> {
    let from = period(
        params.get("from_period").map(String::as_str).unwrap_or(""),
        true,
    );
    let to = period(
        params.get("to_period").map(String::as_str).unwrap_or(""),
        false,
    );
    let from_block = if let Some(stamp) = from {
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT min(height) FROM blocks WHERE canonical AND timestamp>=$1::timestamptz",
        )
        .bind(stamp)
        .fetch_one(pool)
        .await
        .map_err(v2::db)?
    } else {
        None
    };
    let to_block = if let Some(stamp) = to {
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT max(height) FROM blocks WHERE canonical AND timestamp<=$1::timestamptz",
        )
        .bind(stamp)
        .fetch_one(pool)
        .await
        .map_err(v2::db)?
    } else {
        None
    };
    if params.get("from_period").is_some_and(|v| !v.is_empty()) && from_block.is_none() {
        return Ok((Some(i64::MAX), Some(-1)));
    }
    if params.get("to_period").is_some_and(|v| !v.is_empty()) && to_block.is_none() {
        return Ok((Some(i64::MAX), Some(-1)));
    }
    Ok((from_block, to_block))
}

fn period(value: &str, start: bool) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    if value.len() == 10 && value.as_bytes().get(4) == Some(&b'-') {
        Some(format!(
            "{value}T{}",
            if start { "00:00:00Z" } else { "23:59:59Z" }
        ))
    } else {
        Some(value.to_owned())
    }
}

fn tx_row(row: &V) -> Vec<String> {
    vec![
        text(&row["hash"]),
        text(&row["block_number"]),
        unix(row["timestamp"].as_str().unwrap_or("")),
        text(&row["from"]["hash"]),
        text(&row["to"]["hash"]),
        text(&row["created_contract"]["hash"]),
        text(&row["transaction_types"][0]),
        text(&row["value"]),
        text(&row["fee"]["value"]),
        text(&row["status"]),
        text(&row["result"]),
        String::new(),
        String::new(),
        String::new(),
        text(&row["method"]),
    ]
}

fn internal_row(row: &V) -> Vec<String> {
    vec![
        text(&row["transaction_hash"]),
        text(&row["index"]),
        text(&row["block_number"]),
        text(&row["transaction_index"]),
        unix(row["timestamp"].as_str().unwrap_or("")),
        text(&row["from"]["hash"]),
        text(&row["to"]["hash"]),
        String::new(),
        text(&row["type"]),
        text(&row["type"]),
        String::new(),
        text(&row["gas_used"]),
        text(&row["value"]),
        text(&row["input"]),
        text(&row["output"]),
        text(&row["error"]),
        String::new(),
    ]
}

fn transfer_row(row: &V) -> Vec<String> {
    vec![
        text(&row["transaction_hash"]),
        text(&row["block_number"]),
        unix(row["timestamp"].as_str().unwrap_or("")),
        text(&row["from"]["hash"]),
        text(&row["to"]["hash"]),
        text(&row["token"]["address_hash"]),
        text(&row["type"]),
        text(&row["token"]["decimals"]),
        text(&row["token"]["symbol"]),
        text(&row["total"]["value"]),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
    ]
}

fn log_row(row: &V) -> Vec<String> {
    vec![
        text(&row["transaction_hash"]),
        text(&row["index"]),
        text(&row["block_number"]),
        text(&row["block_hash"]),
        text(&row["address"]["hash"]),
        text(&row["data"]),
        text(&row["topics"][0]),
        text(&row["topics"][1]),
        text(&row["topics"][2]),
        text(&row["topics"][3]),
    ]
}

fn filter_row(row: &V) -> Vec<String> {
    vec![
        text(row.get("hash").unwrap_or(&row["transaction_hash"])),
        text(&row["type"]),
        text(&row["method"]),
        text(&row["timestamp"]),
        text(&row["from"]["hash"]),
        text(&row["to"]["hash"]),
        String::new(),
        text(&row["value"]),
        text(&row["token"]["address_hash"]),
        text(&row["token"]["decimals"]),
        text(&row["token"]["symbol"]),
        text(&row["total"]["value"]),
        text(&row["total"]["token_id"]),
        text(&row["block_number"]),
        text(if row["fee"].is_object() {
            &row["fee"]["value"]
        } else {
            &row["fee"]
        }),
        String::new(),
        String::new(),
        String::new(),
    ]
}

fn text(value: &V) -> String {
    value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_i64().map(|n| n.to_string()))
        .or_else(|| value.as_u64().map(|n| n.to_string()))
        .filter(|s| s != "null")
        .unwrap_or_default()
}

fn unix(stamp: &str) -> String {
    let raw = stamp.get(..19).unwrap_or(stamp);
    let parts: Vec<_> = raw.split(['-', 'T', ':', ' ']).collect();
    if parts.len() < 6 {
        return String::new();
    }
    let nums: Option<Vec<i64>> = parts.iter().take(6).map(|p| p.parse().ok()).collect();
    let Some(n) = nums else {
        return String::new();
    };
    let (year, month, day, hour, min, sec) = (n[0], n[1], n[2], n[3], n[4], n[5]);
    let days = days_from_civil(year, month, day);
    (days * 86400 + hour * 3600 + min * 60 + sec).to_string()
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}
