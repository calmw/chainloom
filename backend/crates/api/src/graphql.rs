//! Blockscout-compatible GraphQL queries over the indexed chain data.
use crate::v2;
use async_graphql::{
    ComplexObject, Context, EmptyMutation, EmptySubscription, Interface, Object, Schema,
    SimpleObject,
};
use axum::{Json, extract::State, http::StatusCode};
use chainloom_query::Queries;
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
        count: Option<i32>,
    ) -> async_graphql::Result<TransactionConnection> {
        let limit = first.or(count).unwrap_or(10).clamp(1, 50) as i64;
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT item FROM explorer_txs x WHERE EXISTS (SELECT FROM address_txs a WHERE a.address=$1 AND a.block_hash=x.block_hash AND a.tx_index=x.tx_index) ORDER BY height DESC, tx_index DESC LIMIT $2",
        )
        .bind(v2::bytes(&self.hash, 20).map_err(|_| "invalid address")?)
        .bind(limit)
        .fetch_all(ctx.data::<PgPool>()?)
        .await
        .map_err(|_| "database unavailable")?;
        Ok(tx_connection(rows.iter().map(transaction_from).collect()))
    }
    async fn token_transfers(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        count: Option<i32>,
    ) -> async_graphql::Result<TransferConnection> {
        let limit = first.or(count).unwrap_or(10).clamp(1, 50) as i64;
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT item FROM explorer_transfers WHERE sender=$1 OR recipient=$1 ORDER BY height DESC, tx_index DESC, log_index DESC LIMIT $2",
        )
        .bind(v2::bytes(&self.hash, 20).map_err(|_| "invalid address")?)
        .bind(limit)
        .fetch_all(ctx.data::<PgPool>()?)
        .await
        .map_err(|_| "database unavailable")?;
        Ok(transfer_connection(rows.iter().map(transfer).collect()))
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
    ) -> async_graphql::Result<TransferConnection> {
        let limit = first.unwrap_or(10).clamp(1, 50) as i64;
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT item FROM explorer_transfers WHERE tx_hash=$1 ORDER BY log_index LIMIT $2",
        )
        .bind(v2::bytes(&self.hash, 32).map_err(|_| "invalid transaction hash")?)
        .bind(limit)
        .fetch_all(ctx.data::<PgPool>()?)
        .await
        .map_err(|_| "database unavailable")?;
        Ok(transfer_connection(rows.iter().map(transfer).collect()))
    }
    async fn internal_transactions(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
    ) -> async_graphql::Result<InternalConnection> {
        let limit = first.unwrap_or(10).clamp(1, 50) as i64;
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT item FROM explorer_internal WHERE tx_hash=$1 ORDER BY trace_index LIMIT $2",
        )
        .bind(v2::bytes(&self.hash, 32).map_err(|_| "invalid transaction hash")?)
        .bind(limit)
        .fetch_all(ctx.data::<PgPool>()?)
        .await
        .map_err(|_| "database unavailable")?;
        Ok(internal_connection(
            rows.iter().map(internal_from).collect(),
        ))
    }
    async fn logs(&self, ctx: &Context<'_>, count: Option<i32>) -> async_graphql::Result<Vec<Log>> {
        load_logs(ctx.data::<PgPool>()?, &self.hash, count).await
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
        count: Option<i32>,
    ) -> async_graphql::Result<Vec<Log>> {
        load_logs(ctx.data::<PgPool>()?, &transaction_hash, count).await
    }
    async fn transactions(
        &self,
        ctx: &Context<'_>,
        count: Option<i32>,
    ) -> async_graphql::Result<Vec<Transaction>> {
        let limit = count.unwrap_or(10).clamp(1, 50) as i64;
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT item FROM explorer_txs ORDER BY height DESC, tx_index DESC LIMIT $1",
        )
        .bind(limit)
        .fetch_all(ctx.data::<PgPool>()?)
        .await
        .map_err(|_| "database unavailable")?;
        Ok(rows.iter().map(transaction_from).collect())
    }
    async fn blocks(
        &self,
        ctx: &Context<'_>,
        count: Option<i32>,
    ) -> async_graphql::Result<Vec<Block>> {
        let limit = count.unwrap_or(10).clamp(1, 50) as i64;
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT item FROM explorer_blocks WHERE canonical ORDER BY height DESC LIMIT $1",
        )
        .bind(limit)
        .fetch_all(ctx.data::<PgPool>()?)
        .await
        .map_err(|_| "database unavailable")?;
        Ok(rows.iter().map(block_from).collect())
    }
    async fn token_transfers(
        &self,
        ctx: &Context<'_>,
        token_contract_address_hash: String,
        first: Option<i32>,
        count: Option<i32>,
    ) -> async_graphql::Result<TransferConnection> {
        let limit = first.or(count).unwrap_or(50).clamp(1, 50) as i64;
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT item FROM explorer_transfers WHERE contract=$1 ORDER BY height DESC,tx_index DESC,log_index DESC LIMIT $2",
        )
        .bind(v2::bytes(&token_contract_address_hash, 20).map_err(|_| "invalid token")?)
        .bind(limit)
        .fetch_all(ctx.data::<PgPool>()?)
        .await
        .map_err(|_| "database unavailable")?;
        Ok(transfer_connection(rows.iter().map(transfer).collect()))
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
    let schema = Schema::build(Root, EmptyMutation, EmptySubscription)
        .limit_depth(8)
        .limit_complexity(500)
        .data(pool)
        .finish();
    Ok(Json(schema.execute(request).await))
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
fn tx_connection(nodes: Vec<Transaction>) -> TransactionConnection {
    let edges = nodes
        .into_iter()
        .map(|node| TransactionEdge {
            cursor: format!("{}:{}", node.block_number, node.hash),
            node,
        })
        .collect::<Vec<_>>();
    TransactionConnection {
        page_info: page_info(&edges.iter().map(|e| e.cursor.clone()).collect::<Vec<_>>()),
        edges,
    }
}
fn transfer_connection(nodes: Vec<TokenTransfer>) -> TransferConnection {
    let edges = nodes
        .into_iter()
        .map(|node| TransferEdge {
            cursor: format!("{}:{}", node.transaction_hash, node.log_index),
            node,
        })
        .collect::<Vec<_>>();
    TransferConnection {
        page_info: page_info(&edges.iter().map(|e| e.cursor.clone()).collect::<Vec<_>>()),
        edges,
    }
}
fn internal_connection(nodes: Vec<InternalTransaction>) -> InternalConnection {
    let edges = nodes
        .into_iter()
        .map(|node| InternalEdge {
            cursor: format!("{}:{}", node.transaction_hash, node.index),
            node,
        })
        .collect::<Vec<_>>();
    InternalConnection {
        page_info: page_info(&edges.iter().map(|e| e.cursor.clone()).collect::<Vec<_>>()),
        edges,
    }
}
fn page_info(cursors: &[String]) -> PageInfo {
    PageInfo {
        has_next_page: false,
        has_previous_page: false,
        start_cursor: cursors.first().cloned(),
        end_cursor: cursors.last().cloned(),
    }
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
    let limit = count.unwrap_or(50).clamp(1, 50) as i64;
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT item FROM explorer_logs WHERE tx_hash=$1 ORDER BY log_index LIMIT $2",
    )
    .bind(v2::bytes(hash, 32).map_err(|_| "invalid transaction hash")?)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|_| "database unavailable")?;
    Ok(rows
        .iter()
        .map(|v| Log {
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
        })
        .collect())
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
