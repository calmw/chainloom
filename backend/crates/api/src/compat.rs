//! Read-only compatibility adapters. Only explicitly listed actions are dispatched.
use super::v2::{self, Params};
use async_graphql::{Context, EmptyMutation, EmptySubscription, Object, Schema, SimpleObject};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use chainloom_query::Queries;
use serde_json::{Value, json};
use sqlx::PgPool;

#[derive(SimpleObject)]
struct Address {
    hash: String,
    fetched_coin_balance: Option<String>,
    is_contract: bool,
}
#[derive(SimpleObject)]
struct Transaction {
    hash: String,
    block_number: i64,
    value: String,
    gas_used: String,
    from_address_hash: String,
    to_address_hash: Option<String>,
    input: String,
    status: String,
}
#[derive(SimpleObject)]
struct Block {
    hash: String,
    number: i64,
    gas_used: String,
    gas_limit: String,
    timestamp: String,
}
struct Root;
fn field(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_owned()
}
#[Object]
impl Root {
    async fn address(&self, ctx: &Context<'_>, hash: String) -> async_graphql::Result<Address> {
        let a = v2::bytes(&hash, 20).map_err(|_| "invalid address")?;
        let v = v2::address(ctx.data::<PgPool>()?, &a)
            .await
            .map_err(|_| "database unavailable")?;
        Ok(Address {
            hash: field(&v, "hash"),
            fetched_coin_balance: v["coin_balance"].as_str().map(str::to_owned),
            is_contract: v["is_contract"] == true,
        })
    }
    async fn transaction(
        &self,
        ctx: &Context<'_>,
        hash: String,
    ) -> async_graphql::Result<Option<Transaction>> {
        let h = v2::bytes(&hash, 32).map_err(|_| "invalid transaction hash")?;
        let v: Option<Value> = sqlx::query_scalar("SELECT item FROM explorer_txs WHERE tx_hash=$1")
            .bind(h)
            .fetch_optional(ctx.data::<PgPool>()?)
            .await
            .map_err(|_| "database unavailable")?;
        Ok(v.map(|v| Transaction {
            hash,
            block_number: v["block_number"].as_i64().unwrap_or_default(),
            value: field(&v, "value"),
            gas_used: field(&v, "gas_used"),
            from_address_hash: field(&v["from"], "hash"),
            to_address_hash: v["to"]["hash"].as_str().map(str::to_owned),
            input: field(&v, "raw_input"),
            status: field(&v, "status"),
        }))
    }
    async fn block(&self, ctx: &Context<'_>, number: i64) -> async_graphql::Result<Option<Block>> {
        let v: Option<Value> =
            sqlx::query_scalar("SELECT item FROM explorer_blocks WHERE canonical AND height=$1")
                .bind(number)
                .fetch_optional(ctx.data::<PgPool>()?)
                .await
                .map_err(|_| "database unavailable")?;
        Ok(v.map(|v| Block {
            number,
            hash: field(&v, "hash"),
            gas_used: field(&v, "gas_used"),
            gas_limit: field(&v, "gas_limit"),
            timestamp: field(&v, "timestamp"),
        }))
    }
}
pub async fn graphql(
    State(q): State<Option<Queries>>,
    Json(request): Json<async_graphql::Request>,
) -> Result<Json<async_graphql::Response>, StatusCode> {
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?.0.pool().clone();
    let schema = Schema::build(Root, EmptyMutation, EmptySubscription)
        .limit_depth(8)
        .limit_complexity(100)
        .data(pool)
        .finish();
    Ok(Json(schema.execute(request).await))
}

pub async fn scan(
    State(q): State<Option<Queries>>,
    Query(params): Query<Params>,
) -> Result<Json<Value>, StatusCode> {
    let q = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let p = q.0.pool();
    let arg = |k: &str| params.get(k).map(String::as_str).unwrap_or("");
    let fail = |message: &str| {
        Ok(Json(
            json!({"status":"0","message":"NOTOK","result":message}),
        ))
    };
    let address = || v2::bytes(arg("address"), 20);
    let result=match (arg("module"),arg("action")){
 ("account","balance") if matches!(arg("tag"),""|"latest")=>sqlx::query_scalar::<_,String>("SELECT value::text FROM current_balances WHERE address=$1 AND contract IS NULL").bind(address()?).fetch_optional(p).await.map_err(v2::db)?.map(Value::String),
 ("account","tokenbalance") if matches!(arg("tag"),""|"latest")=>sqlx::query_scalar::<_,String>("SELECT value::text FROM current_balances WHERE address=$1 AND contract=$2 AND token_id IS NULL").bind(address()?).bind(v2::bytes(arg("contractaddress"),20)?).fetch_optional(p).await.map_err(v2::db)?.map(Value::String),
 ("account","txlist")=>{
 let parse=|k:&str,default:i64|if arg(k).is_empty(){Ok(default)}else{arg(k).parse::<i64>().ok().filter(|v|*v>=0).ok_or(StatusCode::BAD_REQUEST)};
 let count=parse("offset",50)?.clamp(1,1000);let page=parse("page",1)?.clamp(1,100000);
 let items=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('hash',cl_hex(tx_hash),'blockNumber',height::text,'blockHash',cl_hex(block_hash),'timeStamp',extract(epoch FROM timestamp)::bigint::text,'from',cl_hex(from_address),'to',coalesce(cl_hex(to_address),''),'value',value::text,'input',cl_hex(input),'gas',item->>'gas_limit','gasPrice',item->>'gas_price','gasUsed',item->>'gas_used','nonce',item->>'nonce','transactionIndex',tx_index::text,'confirmations',item->>'confirmations','isError',CASE WHEN item->>'status'='ok' THEN '0' ELSE '1' END) FROM explorer_txs WHERE (from_address=$1 OR to_address=$1) AND height BETWEEN $2 AND $3 ORDER BY CASE WHEN $4 THEN height ELSE -height END,CASE WHEN $4 THEN tx_index ELSE -tx_index END LIMIT $5 OFFSET $6")
 .bind(address()?).bind(parse("startblock",0)?).bind(parse("endblock",i64::MAX)?).bind(arg("sort")=="asc").bind(count).bind((page-1)*count).fetch_all(p).await.map_err(v2::db)?;
 Some(Value::Array(items))
 }
 ("contract","getabi")=>sqlx::query_scalar::<_,String>("SELECT abi::text FROM current_verifications WHERE address=$1").bind(address()?).fetch_optional(p).await.map_err(v2::db)?.map(Value::String),
 ("transaction","gettxreceiptstatus")=>sqlx::query_scalar("SELECT jsonb_build_object('status',r.status::text) FROM receipts r JOIN canonical_transactions USING(block_hash,tx_index) WHERE tx_hash=$1").bind(v2::bytes(arg("txhash"),32)?).fetch_optional(p).await.map_err(v2::db)?,
 ("block","eth_block_number")|("proxy","eth_blockNumber")=>{
 let n:Option<String>=sqlx::query_scalar("SELECT '0x'||to_hex(live_height) FROM chain_state WHERE live_height IS NOT NULL").fetch_optional(p).await.map_err(v2::db)?;
 return Ok(Json(json!({"jsonrpc":"2.0","id":1,"result":n})))
 }
 _=>return fail("Unsupported module or action")
 };
    match result {
        Some(v) => Ok(Json(json!({"status":"1","message":"OK","result":v}))),
        None => fail("No indexed record"),
    }
}
