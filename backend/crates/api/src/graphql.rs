//! Blockscout-compatible GraphQL queries over the indexed chain data.
use crate::v2;
use async_graphql::{
    ComplexObject, Context, EmptyMutation, Interface, Object, Schema, SimpleObject, Subscription,
};
use axum::{Json, extract::State, http::StatusCode};
use chainloom_query::Queries;
use futures_util::stream::{self, Stream};
use serde_json::Value;
use sqlx::PgPool;

#[derive(SimpleObject, Clone)]
struct PageInfo {
    has_next_page: bool,
    has_previous_page: bool,
    start_cursor: Option<String>,
    end_cursor: Option<String>,
}

#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct Address {
    hash: String,
    fetched_coin_balance: Option<String>,
    fetched_coin_balance_block_number: Option<i64>,
    contract_code: Option<String>,
    is_contract: bool,
    nonce: Option<i64>,
    transactions_count: Option<i64>,
    token_transfers_count: Option<i64>,
}

#[derive(SimpleObject, Clone)]
struct SmartContract {
    address_hash: String,
    name: Option<String>,
    compiler_version: Option<String>,
    contract_source_code: Option<String>,
    abi: Option<String>,
    language: Option<String>,
}

#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct Transaction {
    id: String,
    hash: String,
    block_number: i64,
    block_hash: String,
    value: String,
    gas: Option<String>,
    gas_used: String,
    gas_price: Option<String>,
    from_address_hash: String,
    to_address_hash: Option<String>,
    created_contract_address_hash: Option<String>,
    input: String,
    status: String,
    nonce: Option<String>,
    max_fee_per_gas: Option<String>,
    max_priority_fee_per_gas: Option<String>,
    error: Option<String>,
}

#[derive(SimpleObject, Clone)]
struct Block {
    hash: String,
    number: i64,
    gas_used: String,
    gas_limit: String,
    timestamp: String,
    miner_hash: Option<String>,
    parent_hash: String,
    nonce: Option<String>,
    size: Option<i64>,
    difficulty: Option<String>,
    total_difficulty: Option<String>,
    base_fee_per_gas: Option<String>,
}

#[derive(SimpleObject, Clone)]
struct Token {
    contract_address_hash: String,
    symbol: Option<String>,
    name: Option<String>,
    decimals: Option<String>,
    total_supply: Option<String>,
    holder_count: Option<i64>,
    #[graphql(name = "type")]
    token_type: Option<String>,
}

#[derive(SimpleObject, Clone)]
struct Log {
    transaction_hash: String,
    index: i64,
    address_hash: String,
    data: String,
    first_topic: Option<String>,
}

#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct TokenTransfer {
    id: String,
    transaction_hash: String,
    log_index: i64,
    block_number: i64,
    from_address_hash: String,
    to_address_hash: String,
    token_contract_address_hash: String,
    amount: Option<String>,
    token_id: Option<String>,
}

#[derive(SimpleObject, Clone)]
struct InternalTransaction {
    id: String,
    transaction_hash: String,
    index: i64,
    block_number: i64,
    transaction_index: i64,
    from_address_hash: Option<String>,
    to_address_hash: Option<String>,
    value: String,
    gas_used: Option<String>,
    input: Option<String>,
    output: Option<String>,
    call_type: Option<String>,
    #[graphql(name = "type")]
    kind: Option<String>,
    error: Option<String>,
}

#[derive(SimpleObject)]
struct TransactionEdge {
    cursor: String,
    node: Transaction,
}
#[derive(SimpleObject)]
struct TransactionConnection {
    edges: Vec<TransactionEdge>,
    page_info: PageInfo,
}
#[derive(SimpleObject)]
struct TransferEdge {
    cursor: String,
    node: TokenTransfer,
}
#[derive(SimpleObject)]
struct TransferConnection {
    edges: Vec<TransferEdge>,
    page_info: PageInfo,
}
#[derive(SimpleObject)]
struct InternalEdge {
    cursor: String,
    node: InternalTransaction,
}
#[derive(SimpleObject)]
struct InternalConnection {
    edges: Vec<InternalEdge>,
    page_info: PageInfo,
}
#[derive(SimpleObject)]
struct BlockEdge {
    cursor: String,
    node: Block,
}
#[derive(SimpleObject)]
struct BlockConnection {
    edges: Vec<BlockEdge>,
    page_info: PageInfo,
}
#[derive(SimpleObject)]
struct LogEdge {
    cursor: String,
    node: Log,
}
#[derive(SimpleObject)]
struct LogConnection {
    edges: Vec<LogEdge>,
    page_info: PageInfo,
}

#[derive(Interface)]
#[graphql(field(name = "id", ty = "String"))]
enum Node {
    Transaction(Transaction),
    InternalTransaction(InternalTransaction),
    TokenTransfer(TokenTransfer),
}

struct Root;

#[ComplexObject]
impl Address {
    async fn smart_contract(
        &self,
        ctx: &Context<'_>,
    ) -> async_graphql::Result<Option<SmartContract>> {
        load_contract(ctx.data::<PgPool>()?, &self.hash).await
    }
    async fn transactions(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        last: Option<i32>,
        count: Option<i32>,
        after: Option<String>,
        before: Option<String>,
    ) -> async_graphql::Result<TransactionConnection> {
        let limit = relay_limit(first, last, count, 10);
        let (after_h, after_i) = cursor2(after.as_deref());
        let (before_h, before_i) = cursor2(before.as_deref());
        let backward = relay_backward(last, &after, &before);
        let sql = if backward {
            "SELECT item FROM explorer_txs x WHERE EXISTS (SELECT FROM address_txs a WHERE a.address=$1 AND a.block_hash=x.block_hash AND a.tx_index=x.tx_index) AND ($3::bigint IS NULL OR height<$3 OR (height=$3 AND tx_index<$4)) AND ($5::bigint IS NULL OR height>$5 OR (height=$5 AND tx_index>$6)) ORDER BY height ASC, tx_index ASC LIMIT $2"
        } else {
            "SELECT item FROM explorer_txs x WHERE EXISTS (SELECT FROM address_txs a WHERE a.address=$1 AND a.block_hash=x.block_hash AND a.tx_index=x.tx_index) AND ($3::bigint IS NULL OR height<$3 OR (height=$3 AND tx_index<$4)) AND ($5::bigint IS NULL OR height>$5 OR (height=$5 AND tx_index>$6)) ORDER BY height DESC, tx_index DESC LIMIT $2"
        };
        let rows: Vec<Value> = sqlx::query_scalar(sql)
            .bind(v2::bytes(&self.hash, 20).map_err(|_| "invalid address")?)
            .bind(limit + 1)
            .bind(after_h)
            .bind(after_i)
            .bind(before_h)
            .bind(before_i)
            .fetch_all(ctx.data::<PgPool>()?)
            .await
            .map_err(|_| "database unavailable")?;
        Ok(tx_connection(rows, limit, after.is_some(), backward))
    }
    async fn token_transfers(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        last: Option<i32>,
        count: Option<i32>,
        after: Option<String>,
        before: Option<String>,
    ) -> async_graphql::Result<TransferConnection> {
        let limit = relay_limit(first, last, count, 10);
        let backward = relay_backward(last, &after, &before);
        let rows = transfer_page(
            ctx.data::<PgPool>()?,
            false,
            false,
            Some(v2::bytes(&self.hash, 20).map_err(|_| "invalid address")?),
            limit,
            after.as_deref(),
            before.as_deref(),
            backward,
        )
        .await?;
        Ok(transfer_connection(rows, limit, after.is_some(), backward))
    }
}

#[ComplexObject]
impl Transaction {
    async fn block(&self, ctx: &Context<'_>) -> async_graphql::Result<Option<Block>> {
        load_block(ctx.data::<PgPool>()?, self.block_number).await
    }
    async fn token_transfers(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        last: Option<i32>,
        after: Option<String>,
        before: Option<String>,
    ) -> async_graphql::Result<TransferConnection> {
        let limit = relay_limit(first, last, None, 10);
        let backward = relay_backward(last, &after, &before);
        let rows = transfer_page(
            ctx.data::<PgPool>()?,
            true,
            false,
            Some(v2::bytes(&self.hash, 32).map_err(|_| "invalid transaction hash")?),
            limit,
            after.as_deref(),
            before.as_deref(),
            backward,
        )
        .await?;
        Ok(transfer_connection(rows, limit, after.is_some(), backward))
    }
    async fn internal_transactions(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        last: Option<i32>,
        after: Option<String>,
        before: Option<String>,
    ) -> async_graphql::Result<InternalConnection> {
        let limit = relay_limit(first, last, None, 10);
        let after_i = after
            .as_deref()
            .and_then(|c| c.rsplit(':').next())
            .and_then(|v| v.parse::<i64>().ok());
        let before_i = before
            .as_deref()
            .and_then(|c| c.rsplit(':').next())
            .and_then(|v| v.parse::<i64>().ok());
        let backward = relay_backward(last, &after, &before);
        let sql = if backward {
            "SELECT item FROM explorer_internal WHERE tx_hash=$1 AND ($3::bigint IS NULL OR trace_index>$3) AND ($4::bigint IS NULL OR trace_index<$4) ORDER BY trace_index DESC LIMIT $2"
        } else {
            "SELECT item FROM explorer_internal WHERE tx_hash=$1 AND ($3::bigint IS NULL OR trace_index>$3) AND ($4::bigint IS NULL OR trace_index<$4) ORDER BY trace_index LIMIT $2"
        };
        let mut rows: Vec<Value> = sqlx::query_scalar(sql)
            .bind(v2::bytes(&self.hash, 32).map_err(|_| "invalid transaction hash")?)
            .bind(limit + 1)
            .bind(after_i)
            .bind(before_i)
            .fetch_all(ctx.data::<PgPool>()?)
            .await
            .map_err(|_| "database unavailable")?;
        let more = rows.len() as i64 > limit;
        rows.truncate(limit as usize);
        if backward {
            rows.reverse();
        }
        Ok(internal_connection(
            rows,
            if backward { before.is_some() } else { more },
            if backward { more } else { after.is_some() },
        ))
    }
    async fn logs(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        last: Option<i32>,
        count: Option<i32>,
        after: Option<String>,
        before: Option<String>,
    ) -> async_graphql::Result<LogConnection> {
        log_connection(
            ctx.data::<PgPool>()?,
            &self.hash,
            first,
            last,
            count,
            after.as_deref(),
            before.as_deref(),
        )
        .await
    }
}

#[ComplexObject]
impl TokenTransfer {
    async fn transaction(&self, ctx: &Context<'_>) -> async_graphql::Result<Option<Transaction>> {
        load_transaction(ctx.data::<PgPool>()?, &self.transaction_hash).await
    }
    async fn token(&self, ctx: &Context<'_>) -> async_graphql::Result<Option<Token>> {
        load_token(ctx.data::<PgPool>()?, &self.token_contract_address_hash).await
    }
}

#[Object]
impl Root {
    async fn address(&self, ctx: &Context<'_>, hash: String) -> async_graphql::Result<Address> {
        load_address(ctx.data::<PgPool>()?, &hash).await
    }
    async fn addresses(
        &self,
        ctx: &Context<'_>,
        hashes: Vec<String>,
    ) -> async_graphql::Result<Vec<Address>> {
        if hashes.len() > 50 {
            return Err("too many hashes".into());
        }
        let mut out = Vec::new();
        for hash in hashes {
            out.push(load_address(ctx.data::<PgPool>()?, &hash).await?);
        }
        Ok(out)
    }
    async fn transaction(
        &self,
        ctx: &Context<'_>,
        hash: String,
    ) -> async_graphql::Result<Option<Transaction>> {
        load_transaction(ctx.data::<PgPool>()?, &hash).await
    }
    async fn block(&self, ctx: &Context<'_>, number: i64) -> async_graphql::Result<Option<Block>> {
        load_block(ctx.data::<PgPool>()?, number).await
    }
    async fn token(
        &self,
        ctx: &Context<'_>,
        contract_address_hash: String,
    ) -> async_graphql::Result<Option<Token>> {
        load_token(ctx.data::<PgPool>()?, &contract_address_hash).await
    }
    async fn logs(
        &self,
        ctx: &Context<'_>,
        transaction_hash: String,
        first: Option<i32>,
        last: Option<i32>,
        count: Option<i32>,
        after: Option<String>,
        before: Option<String>,
    ) -> async_graphql::Result<LogConnection> {
        log_connection(
            ctx.data::<PgPool>()?,
            &transaction_hash,
            first,
            last,
            count,
            after.as_deref(),
            before.as_deref(),
        )
        .await
    }
    async fn transactions(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        last: Option<i32>,
        count: Option<i32>,
        after: Option<String>,
        before: Option<String>,
    ) -> async_graphql::Result<TransactionConnection> {
        let limit = relay_limit(first, last, count, 10);
        let (after_h, after_i) = cursor2(after.as_deref());
        let (before_h, before_i) = cursor2(before.as_deref());
        let backward = relay_backward(last, &after, &before);
        let sql = if backward {
            "SELECT item FROM explorer_txs WHERE ($1::bytea IS NULL OR true) AND ($3::bigint IS NULL OR height<$3 OR (height=$3 AND tx_index<$4)) AND ($5::bigint IS NULL OR height>$5 OR (height=$5 AND tx_index>$6)) ORDER BY height ASC, tx_index ASC LIMIT $2"
        } else {
            "SELECT item FROM explorer_txs WHERE ($1::bytea IS NULL OR true) AND ($3::bigint IS NULL OR height<$3 OR (height=$3 AND tx_index<$4)) AND ($5::bigint IS NULL OR height>$5 OR (height=$5 AND tx_index>$6)) ORDER BY height DESC, tx_index DESC LIMIT $2"
        };
        let rows: Vec<Value> = sqlx::query_scalar(sql)
            .bind(Option::<Vec<u8>>::None)
            .bind(limit + 1)
            .bind(after_h)
            .bind(after_i)
            .bind(before_h)
            .bind(before_i)
            .fetch_all(ctx.data::<PgPool>()?)
            .await
            .map_err(|_| "database unavailable")?;
        Ok(tx_connection(rows, limit, after.is_some(), backward))
    }
    async fn blocks(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        last: Option<i32>,
        count: Option<i32>,
        after: Option<String>,
        before: Option<String>,
    ) -> async_graphql::Result<BlockConnection> {
        let limit = relay_limit(first, last, count, 10);
        let after_n = after.as_deref().and_then(|v| v.parse::<i64>().ok());
        let before_n = before.as_deref().and_then(|v| v.parse::<i64>().ok());
        let backward = relay_backward(last, &after, &before);
        let sql = if backward {
            "SELECT item FROM explorer_blocks WHERE canonical AND ($1::bytea IS NULL OR true) AND ($3::bigint IS NULL OR height<$3) AND ($4::bigint IS NULL OR height>$4) ORDER BY height ASC LIMIT $2"
        } else {
            "SELECT item FROM explorer_blocks WHERE canonical AND ($1::bytea IS NULL OR true) AND ($3::bigint IS NULL OR height<$3) AND ($4::bigint IS NULL OR height>$4) ORDER BY height DESC LIMIT $2"
        };
        let rows: Vec<Value> = sqlx::query_scalar(sql)
            .bind(Option::<Vec<u8>>::None)
            .bind(limit + 1)
            .bind(after_n)
            .bind(before_n)
            .fetch_all(ctx.data::<PgPool>()?)
            .await
            .map_err(|_| "database unavailable")?;
        Ok(block_connection(rows, limit, after.is_some(), backward))
    }
    async fn token_transfers(
        &self,
        ctx: &Context<'_>,
        token_contract_address_hash: String,
        first: Option<i32>,
        last: Option<i32>,
        count: Option<i32>,
        after: Option<String>,
        before: Option<String>,
    ) -> async_graphql::Result<TransferConnection> {
        let limit = relay_limit(first, last, count, 50);
        let backward = relay_backward(last, &after, &before);
        let rows = transfer_page(
            ctx.data::<PgPool>()?,
            false,
            true,
            Some(v2::bytes(&token_contract_address_hash, 20).map_err(|_| "invalid token")?),
            limit,
            after.as_deref(),
            before.as_deref(),
            backward,
        )
        .await?;
        Ok(transfer_connection(rows, limit, after.is_some(), backward))
    }
    async fn node(&self, ctx: &Context<'_>, id: String) -> async_graphql::Result<Option<Node>> {
        let raw = id;
        if raw.starts_with("0x") && raw.len() == 66 {
            return Ok(load_transaction(ctx.data::<PgPool>()?, &raw)
                .await?
                .map(Node::Transaction));
        }
        if let Ok(value) = serde_json::from_str::<Value>(&raw) {
            if let (Some(hash), Some(index)) =
                (value["transaction_hash"].as_str(), value["index"].as_i64())
            {
                let row: Option<Value> = sqlx::query_scalar(
                    "SELECT item FROM explorer_internal WHERE tx_hash=$1 AND trace_index=$2",
                )
                .bind(v2::bytes(hash, 32).map_err(|_| "invalid node")?)
                .bind(index as i32)
                .fetch_optional(ctx.data::<PgPool>()?)
                .await
                .map_err(|_| "database unavailable")?;
                return Ok(row.map(|v| Node::InternalTransaction(internal_from(&v))));
            }
            if let (Some(hash), Some(index)) = (
                value["transaction_hash"].as_str(),
                value["log_index"].as_i64(),
            ) {
                let row: Option<Value> = sqlx::query_scalar(
                    "SELECT item FROM explorer_transfers WHERE tx_hash=$1 AND log_index=$2 LIMIT 1",
                )
                .bind(v2::bytes(hash, 32).map_err(|_| "invalid node")?)
                .bind(index as i32)
                .fetch_optional(ctx.data::<PgPool>()?)
                .await
                .map_err(|_| "database unavailable")?;
                return Ok(row.map(|v| Node::TokenTransfer(transfer(&v))));
            }
        }
        Ok(None)
    }
}

pub async fn handle(
    State(q): State<Option<Queries>>,
    Json(request): Json<async_graphql::Request>,
) -> Result<Json<async_graphql::Response>, StatusCode> {
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?.0.pool().clone();
    Ok(Json(schema(pool).execute(request).await))
}

fn schema(pool: PgPool) -> Schema<Root, EmptyMutation, Events> {
    Schema::build(Root, EmptyMutation, Events)
        .limit_depth(8)
        .limit_complexity(500)
        .data(pool)
        .finish()
}

struct Events;

#[Subscription]
impl Events {
    async fn token_transfers(
        &self,
        ctx: &Context<'_>,
    ) -> async_graphql::Result<impl Stream<Item = TokenTransfer>> {
        let pool = ctx.data::<PgPool>()?.clone();
        Ok(stream::unfold(
            (pool, None::<String>),
            |(pool, seen)| async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    let row: Option<Value> = sqlx::query_scalar(
                    "SELECT item FROM explorer_transfers ORDER BY height DESC, tx_index DESC, log_index DESC LIMIT 1",
                )
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten();
                    let Some(row) = row else { continue };
                    let key = format!(
                        "{}:{}:{}",
                        row["block_number"], row["transaction_index"], row["log_index"]
                    );
                    if seen.as_deref() == Some(key.as_str()) {
                        continue;
                    }
                    return Some((transfer(&row), (pool, Some(key))));
                }
            },
        ))
    }
}

pub async fn upgrade(
    State(q): State<Option<Queries>>,
    ws: axum::extract::WebSocketUpgrade,
) -> Result<axum::response::Response, StatusCode> {
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?.0.pool().clone();
    Ok(ws.on_upgrade(move |socket| graphql_socket(socket, pool)))
}

async fn graphql_socket(mut socket: axum::extract::ws::WebSocket, pool: PgPool) {
    use axum::extract::ws::Message;
    use futures_util::StreamExt;
    let schema = schema(pool);
    while let Some(Ok(Message::Text(text))) = socket.recv().await {
        let Ok(frame) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        match frame["type"].as_str() {
            Some("connection_init") => {
                let _ = socket
                    .send(Message::Text(
                        json_text(&serde_json::json!({"type":"connection_ack"})).into(),
                    ))
                    .await;
            }
            Some("ping") => {
                let _ = socket
                    .send(Message::Text(
                        json_text(&serde_json::json!({"type":"pong"})).into(),
                    ))
                    .await;
            }
            Some("subscribe") => {
                let id = frame["id"].as_str().unwrap_or("1").to_owned();
                let query = frame["payload"]["query"].as_str().unwrap_or("").to_owned();
                let mut stream = schema.execute_stream(async_graphql::Request::new(query));
                while let Some(response) = stream.next().await {
                    let payload = serde_json::to_value(&response).unwrap_or(Value::Null);
                    let message = serde_json::json!({"id": id, "type": "next", "payload": payload});
                    if socket
                        .send(Message::Text(json_text(&message).into()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
            _ => {}
        }
    }
}

fn json_text(value: &Value) -> String {
    value.to_string()
}

fn field(v: &Value, k: &str) -> String {
    v[k].as_str()
        .map(str::to_owned)
        .or_else(|| v[k].as_i64().map(|n| n.to_string()))
        .unwrap_or_default()
}
fn transfer(v: &Value) -> TokenTransfer {
    TokenTransfer {
        id: serde_json::json!({"transaction_hash": field(v, "transaction_hash"), "log_index": v["log_index"].as_i64().unwrap_or_default()}).to_string(),
        transaction_hash: field(v, "transaction_hash"),
        log_index: v["log_index"].as_i64().unwrap_or_default(),
        block_number: v["block_number"].as_i64().unwrap_or_default(),
        from_address_hash: field(&v["from"], "hash"),
        to_address_hash: field(&v["to"], "hash"),
        token_contract_address_hash: field(&v["token"], "address_hash"),
        amount: v["total"]["value"].as_str().map(str::to_owned),
        token_id: v["total"]["token_id"].as_str().map(str::to_owned),
    }
}
fn transaction_from(v: &Value) -> Transaction {
    Transaction {
        id: field(v, "hash"),
        hash: field(v, "hash"),
        block_number: v["block_number"].as_i64().unwrap_or_default(),
        block_hash: field(v, "block_hash"),
        value: field(v, "value"),
        gas: v["gas_limit"].as_str().map(str::to_owned),
        gas_used: field(v, "gas_used"),
        gas_price: v["gas_price"].as_str().map(str::to_owned),
        from_address_hash: field(&v["from"], "hash"),
        to_address_hash: v["to"]["hash"].as_str().map(str::to_owned),
        created_contract_address_hash: v["created_contract"]["hash"].as_str().map(str::to_owned),
        input: field(v, "raw_input"),
        status: field(v, "status"),
        nonce: v["nonce"]
            .as_i64()
            .map(|n| n.to_string())
            .or(v["nonce"].as_str().map(str::to_owned)),
        max_fee_per_gas: v["max_fee_per_gas"].as_str().map(str::to_owned),
        max_priority_fee_per_gas: v["max_priority_fee_per_gas"].as_str().map(str::to_owned),
        error: (v["status"] == "error").then(|| "error".into()),
    }
}
fn block_from(v: &Value) -> Block {
    Block {
        number: v["height"]
            .as_i64()
            .or(v["number"].as_i64())
            .unwrap_or_default(),
        hash: field(v, "hash"),
        gas_used: field(v, "gas_used"),
        gas_limit: field(v, "gas_limit"),
        timestamp: field(v, "timestamp"),
        miner_hash: v["miner"]["hash"].as_str().map(str::to_owned),
        parent_hash: field(v, "parent_hash"),
        nonce: v["nonce"].as_str().map(str::to_owned),
        size: v["size"].as_i64(),
        difficulty: v["difficulty"].as_str().map(str::to_owned),
        total_difficulty: v["total_difficulty"].as_str().map(str::to_owned),
        base_fee_per_gas: v["base_fee_per_gas"]
            .as_str()
            .or(v["base_fee"].as_str())
            .map(str::to_owned),
    }
}
fn internal_from(v: &Value) -> InternalTransaction {
    InternalTransaction {
        id: serde_json::json!({"transaction_hash": field(v, "transaction_hash"), "index": v["index"].as_i64().unwrap_or_default()}).to_string(),
        transaction_hash: field(v, "transaction_hash"),
        index: v["index"].as_i64().unwrap_or_default(),
        block_number: v["block_number"].as_i64().unwrap_or_default(),
        transaction_index: v["transaction_index"].as_i64().unwrap_or_default(),
        from_address_hash: v["from"]["hash"].as_str().map(str::to_owned),
        to_address_hash: v["to"]["hash"].as_str().map(str::to_owned),
        value: field(v, "value"),
        gas_used: v["gas_used"].as_str().map(str::to_owned),
        input: v["input"].as_str().map(str::to_owned),
        output: v["output"].as_str().map(str::to_owned),
        call_type: v["type"].as_str().map(str::to_owned),
        kind: v["type"].as_str().map(str::to_owned),
        error: v["error"].as_str().map(str::to_owned),
    }
}
fn relay_limit(first: Option<i32>, last: Option<i32>, count: Option<i32>, default: i32) -> i64 {
    first.or(last).or(count).unwrap_or(default).clamp(1, 50) as i64
}
fn relay_backward(last: Option<i32>, after: &Option<String>, before: &Option<String>) -> bool {
    last.is_some() || (before.is_some() && after.is_none())
}
fn page_slice(mut rows: Vec<Value>, limit: i64, backward: bool) -> (Vec<Value>, bool) {
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    if backward {
        rows.reverse();
    }
    (rows, more)
}
fn tx_connection(
    rows: Vec<Value>,
    limit: i64,
    previous: bool,
    backward: bool,
) -> TransactionConnection {
    let (rows, more) = page_slice(rows, limit, backward);
    let edges = rows
        .into_iter()
        .map(|row| {
            let node = transaction_from(&row);
            TransactionEdge {
                cursor: format!(
                    "{}:{}",
                    node.block_number,
                    row["position"].as_i64().unwrap_or(0)
                ),
                node,
            }
        })
        .collect::<Vec<_>>();
    TransactionConnection {
        page_info: page_info(
            &edges.iter().map(|e| e.cursor.clone()).collect::<Vec<_>>(),
            if backward { true } else { more },
            if backward { more } else { previous },
        ),
        edges,
    }
}
fn transfer_connection(
    rows: Vec<Value>,
    limit: i64,
    previous: bool,
    backward: bool,
) -> TransferConnection {
    let (rows, more) = page_slice(rows, limit, backward);
    let edges = rows
        .into_iter()
        .map(|row| {
            let node = transfer(&row);
            TransferEdge {
                cursor: format!(
                    "{}:{}:{}",
                    node.block_number,
                    row["transaction_index"].as_i64().unwrap_or(0),
                    node.log_index
                ),
                node,
            }
        })
        .collect::<Vec<_>>();
    TransferConnection {
        page_info: page_info(
            &edges.iter().map(|e| e.cursor.clone()).collect::<Vec<_>>(),
            if backward { true } else { more },
            if backward { more } else { previous },
        ),
        edges,
    }
}
fn block_connection(
    rows: Vec<Value>,
    limit: i64,
    previous: bool,
    backward: bool,
) -> BlockConnection {
    let (rows, more) = page_slice(rows, limit, backward);
    let edges = rows
        .into_iter()
        .map(|row| {
            let node = block_from(&row);
            BlockEdge {
                cursor: node.number.to_string(),
                node,
            }
        })
        .collect::<Vec<_>>();
    BlockConnection {
        page_info: page_info(
            &edges.iter().map(|e| e.cursor.clone()).collect::<Vec<_>>(),
            if backward { true } else { more },
            if backward { more } else { previous },
        ),
        edges,
    }
}
fn log_from(hash: &str, v: &Value) -> Log {
    Log {
        transaction_hash: hash.to_owned(),
        index: v["index"]
            .as_i64()
            .or(v["log_index"].as_i64())
            .unwrap_or_default(),
        address_hash: field(&v["address"], "hash"),
        data: field(v, "data"),
        first_topic: v["topics"]
            .get(0)
            .and_then(|t| t.as_str())
            .map(str::to_owned),
    }
}
async fn log_connection(
    pool: &PgPool,
    hash: &str,
    first: Option<i32>,
    last: Option<i32>,
    count: Option<i32>,
    after: Option<&str>,
    before: Option<&str>,
) -> async_graphql::Result<LogConnection> {
    let limit = relay_limit(first, last, count, 50);
    let after_i = after.and_then(|v| v.parse::<i64>().ok());
    let before_i = before.and_then(|v| v.parse::<i64>().ok());
    let backward = last.is_some() || (before.is_some() && after.is_none());
    let sql = if backward {
        "SELECT item FROM explorer_logs WHERE tx_hash=$1 AND ($3::bigint IS NULL OR log_index>$3) AND ($4::bigint IS NULL OR log_index<$4) ORDER BY log_index DESC LIMIT $2"
    } else {
        "SELECT item FROM explorer_logs WHERE tx_hash=$1 AND ($3::bigint IS NULL OR log_index>$3) AND ($4::bigint IS NULL OR log_index<$4) ORDER BY log_index LIMIT $2"
    };
    let mut rows: Vec<Value> = sqlx::query_scalar(sql)
        .bind(v2::bytes(hash, 32).map_err(|_| "invalid transaction hash")?)
        .bind(limit + 1)
        .bind(after_i)
        .bind(before_i)
        .fetch_all(pool)
        .await
        .map_err(|_| "database unavailable")?;
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    if backward {
        rows.reverse();
    }
    let edges = rows
        .iter()
        .map(|row| {
            let node = log_from(hash, row);
            LogEdge {
                cursor: node.index.to_string(),
                node,
            }
        })
        .collect::<Vec<_>>();
    Ok(LogConnection {
        page_info: page_info(
            &edges.iter().map(|e| e.cursor.clone()).collect::<Vec<_>>(),
            if backward { before.is_some() } else { more },
            if backward { more } else { after.is_some() },
        ),
        edges,
    })
}
fn internal_connection(rows: Vec<Value>, more: bool, previous: bool) -> InternalConnection {
    let edges = rows
        .into_iter()
        .map(|row| {
            let node = internal_from(&row);
            InternalEdge {
                cursor: format!("{}:{}", node.transaction_hash, node.index),
                node,
            }
        })
        .collect::<Vec<_>>();
    InternalConnection {
        page_info: page_info(
            &edges.iter().map(|e| e.cursor.clone()).collect::<Vec<_>>(),
            more,
            previous,
        ),
        edges,
    }
}
fn page_info(cursors: &[String], next: bool, previous: bool) -> PageInfo {
    PageInfo {
        has_next_page: next,
        has_previous_page: previous,
        start_cursor: cursors.first().cloned(),
        end_cursor: cursors.last().cloned(),
    }
}
fn cursor2(cursor: Option<&str>) -> (Option<i64>, Option<i64>) {
    let Some(cursor) = cursor else {
        return (None, None);
    };
    let mut parts = cursor.split(':');
    (
        parts.next().and_then(|v| v.parse().ok()),
        parts.next().and_then(|v| v.parse().ok()),
    )
}
fn cursor3(cursor: Option<&str>) -> (Option<i64>, Option<i64>, Option<i64>) {
    let Some(cursor) = cursor else {
        return (None, None, None);
    };
    let mut parts = cursor.split(':');
    (
        parts.next().and_then(|v| v.parse().ok()),
        parts.next().and_then(|v| v.parse().ok()),
        parts.next().and_then(|v| v.parse().ok()),
    )
}
async fn transfer_page(
    pool: &PgPool,
    by_tx: bool,
    by_token: bool,
    key: Option<Vec<u8>>,
    limit: i64,
    after: Option<&str>,
    before: Option<&str>,
    backward: bool,
) -> async_graphql::Result<Vec<Value>> {
    if by_tx {
        let (_, _, al) = cursor3(after);
        let (_, _, bl) = cursor3(before);
        let after_i = after.and_then(|c| c.parse::<i64>().ok()).or(al);
        let before_i = before.and_then(|c| c.parse::<i64>().ok()).or(bl);
        let sql = if backward {
            "SELECT item FROM explorer_transfers WHERE tx_hash=$1 AND ($3::bigint IS NULL OR log_index>$3) AND ($4::bigint IS NULL OR log_index<$4) ORDER BY log_index DESC LIMIT $2"
        } else {
            "SELECT item FROM explorer_transfers WHERE tx_hash=$1 AND ($3::bigint IS NULL OR log_index>$3) AND ($4::bigint IS NULL OR log_index<$4) ORDER BY log_index LIMIT $2"
        };
        return sqlx::query_scalar(sql)
            .bind(key)
            .bind(limit + 1)
            .bind(after_i)
            .bind(before_i)
            .fetch_all(pool)
            .await
            .map_err(|_| "database unavailable".into());
    }
    let (ah, ai, al) = cursor3(after);
    let (bh, bi, bl) = cursor3(before);
    let sql = match (by_token, backward) {
        (true, true) => {
            "SELECT item FROM explorer_transfers WHERE contract=$1 AND ($3::bigint IS NULL OR height<$3 OR (height=$3 AND tx_index<$4) OR (height=$3 AND tx_index=$4 AND log_index<$5)) AND ($6::bigint IS NULL OR height>$6 OR (height=$6 AND tx_index>$7) OR (height=$6 AND tx_index=$7 AND log_index>$8)) ORDER BY height ASC, tx_index ASC, log_index ASC LIMIT $2"
        }
        (true, false) => {
            "SELECT item FROM explorer_transfers WHERE contract=$1 AND ($3::bigint IS NULL OR height<$3 OR (height=$3 AND tx_index<$4) OR (height=$3 AND tx_index=$4 AND log_index<$5)) AND ($6::bigint IS NULL OR height>$6 OR (height=$6 AND tx_index>$7) OR (height=$6 AND tx_index=$7 AND log_index>$8)) ORDER BY height DESC, tx_index DESC, log_index DESC LIMIT $2"
        }
        (false, true) => {
            "SELECT item FROM explorer_transfers WHERE (sender=$1 OR recipient=$1) AND ($3::bigint IS NULL OR height<$3 OR (height=$3 AND tx_index<$4) OR (height=$3 AND tx_index=$4 AND log_index<$5)) AND ($6::bigint IS NULL OR height>$6 OR (height=$6 AND tx_index>$7) OR (height=$6 AND tx_index=$7 AND log_index>$8)) ORDER BY height ASC, tx_index ASC, log_index ASC LIMIT $2"
        }
        (false, false) => {
            "SELECT item FROM explorer_transfers WHERE (sender=$1 OR recipient=$1) AND ($3::bigint IS NULL OR height<$3 OR (height=$3 AND tx_index<$4) OR (height=$3 AND tx_index=$4 AND log_index<$5)) AND ($6::bigint IS NULL OR height>$6 OR (height=$6 AND tx_index>$7) OR (height=$6 AND tx_index=$7 AND log_index>$8)) ORDER BY height DESC, tx_index DESC, log_index DESC LIMIT $2"
        }
    };
    sqlx::query_scalar(sql)
        .bind(key)
        .bind(limit + 1)
        .bind(ah)
        .bind(ai)
        .bind(al)
        .bind(bh)
        .bind(bi)
        .bind(bl)
        .fetch_all(pool)
        .await
        .map_err(|_| "database unavailable".into())
}

async fn load_address(pool: &PgPool, hash: &str) -> async_graphql::Result<Address> {
    let a = v2::bytes(hash, 20).map_err(|_| "invalid address")?;
    let mut v = v2::address(pool, &a)
        .await
        .map_err(|_| "database unavailable")?;
    crate::proxy::enrich_address(pool, &mut v).await;
    let code: Option<String> = sqlx::query_scalar(
        "SELECT cl_hex(runtime_code) FROM current_contract_codes WHERE address=$1",
    )
    .bind(&a)
    .fetch_optional(pool)
    .await
    .map_err(|_| "database unavailable")?;
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM address_txs x JOIN blocks b ON b.hash=x.block_hash AND b.canonical WHERE x.address=$1), (SELECT count(*) FROM explorer_transfers WHERE sender=$1 OR recipient=$1)",
    )
    .bind(&a)
    .fetch_one(pool)
    .await
    .unwrap_or((0, 0));
    Ok(Address {
        hash: field(&v, "hash"),
        fetched_coin_balance: v["coin_balance"].as_str().map(str::to_owned),
        fetched_coin_balance_block_number: v["block_number_balance_updated_at"].as_i64(),
        is_contract: v["is_contract"] == true,
        contract_code: code,
        nonce: None,
        transactions_count: Some(counts.0),
        token_transfers_count: Some(counts.1),
    })
}
async fn load_transaction(pool: &PgPool, hash: &str) -> async_graphql::Result<Option<Transaction>> {
    let v: Option<Value> = sqlx::query_scalar("SELECT item FROM explorer_txs WHERE tx_hash=$1")
        .bind(v2::bytes(hash, 32).map_err(|_| "invalid transaction hash")?)
        .fetch_optional(pool)
        .await
        .map_err(|_| "database unavailable")?;
    Ok(v.map(|v| {
        let mut tx = transaction_from(&v);
        tx.hash = hash.to_owned();
        tx.id = hash.to_owned();
        tx
    }))
}
async fn load_block(pool: &PgPool, number: i64) -> async_graphql::Result<Option<Block>> {
    let v: Option<Value> =
        sqlx::query_scalar("SELECT item FROM explorer_blocks WHERE canonical AND height=$1")
            .bind(number)
            .fetch_optional(pool)
            .await
            .map_err(|_| "database unavailable")?;
    Ok(v.map(|v| {
        let mut block = block_from(&v);
        block.number = number;
        block
    }))
}
async fn load_token(pool: &PgPool, hash: &str) -> async_graphql::Result<Option<Token>> {
    let row: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('symbol',symbol,'name',name,'decimals',item->>'decimals','total_supply',item->>'total_supply','holder_count',item->>'holders_count','type',item->>'type') FROM explorer_tokens WHERE contract=$1",
    )
    .bind(v2::bytes(hash, 20).map_err(|_| "invalid token")?)
    .fetch_optional(pool)
    .await
    .map_err(|_| "database unavailable")?;
    Ok(row.map(|v| Token {
        contract_address_hash: hash.to_owned(),
        symbol: v["symbol"].as_str().map(str::to_owned),
        name: v["name"].as_str().map(str::to_owned),
        decimals: v["decimals"].as_str().map(str::to_owned),
        total_supply: v["total_supply"].as_str().map(str::to_owned),
        holder_count: v["holder_count"].as_str().and_then(|n| n.parse().ok()),
        token_type: v["type"].as_str().map(str::to_owned),
    }))
}
async fn load_logs(
    pool: &PgPool,
    hash: &str,
    count: Option<i32>,
) -> async_graphql::Result<Vec<Log>> {
    let page = log_connection(pool, hash, None, None, count, None, None).await?;
    Ok(page.edges.into_iter().map(|edge| edge.node).collect())
}
async fn load_contract(pool: &PgPool, hash: &str) -> async_graphql::Result<Option<SmartContract>> {
    let row: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('name',v.settings->>'contract','compiler_version',v.compiler,'source',v.sources->(v.settings->>'file')->>'content','abi',v.abi,'language',v.language) FROM current_contract_codes c LEFT JOIN current_verifications v USING(address,code_hash) WHERE c.address=$1",
    )
    .bind(v2::bytes(hash, 20).map_err(|_| "invalid address")?)
    .fetch_optional(pool)
    .await
    .map_err(|_| "database unavailable")?;
    Ok(row.map(|v| SmartContract {
        address_hash: hash.to_owned(),
        name: v["name"].as_str().map(str::to_owned),
        compiler_version: v["compiler_version"].as_str().map(str::to_owned),
        contract_source_code: v["source"].as_str().map(str::to_owned),
        abi: (!v["abi"].is_null()).then(|| v["abi"].to_string()),
        language: v["language"].as_str().map(str::to_owned),
    }))
}
