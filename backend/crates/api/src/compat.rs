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
    contract_code: Option<String>,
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
    block_hash: String,
    nonce: Option<String>,
}
#[derive(SimpleObject)]
struct Block {
    hash: String,
    number: i64,
    gas_used: String,
    gas_limit: String,
    timestamp: String,
    miner_hash: Option<String>,
    parent_hash: String,
}
#[derive(SimpleObject)]
struct Token {
    contract_address_hash: String,
    symbol: Option<String>,
    name: Option<String>,
    decimals: Option<String>,
    total_supply: Option<String>,
    holder_count: Option<i64>,
}
#[derive(SimpleObject)]
struct Log {
    transaction_hash: String,
    index: i64,
    address_hash: String,
    data: String,
    first_topic: Option<String>,
}
#[derive(SimpleObject)]
struct TokenTransfer {
    transaction_hash: String,
    log_index: i64,
    from_address_hash: String,
    to_address_hash: String,
    token_contract_address_hash: String,
    amount: Option<String>,
    token_id: Option<String>,
}
struct Root;
fn field(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_owned()
}
fn transfer(v: &Value) -> TokenTransfer {
    TokenTransfer {
        transaction_hash: field(v, "transaction_hash"),
        log_index: v["log_index"].as_i64().unwrap_or_default(),
        from_address_hash: field(&v["from"], "hash"),
        to_address_hash: field(&v["to"], "hash"),
        token_contract_address_hash: field(&v["token"], "address_hash"),
        amount: v["total"]["value"].as_str().map(str::to_owned),
        token_id: v["total"]["token_id"].as_str().map(str::to_owned),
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
        let h = v2::bytes(&hash, 32).map_err(|_| "invalid transaction hash")?;
        let v: Option<Value> = sqlx::query_scalar("SELECT item FROM explorer_txs WHERE tx_hash=$1")
            .bind(h)
            .fetch_optional(ctx.data::<PgPool>()?)
            .await
            .map_err(|_| "database unavailable")?;
        Ok(v.map(|v| {
            let mut tx = transaction_from(&v);
            tx.hash = hash;
            tx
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
            miner_hash: v["miner"]["hash"].as_str().map(str::to_owned),
            parent_hash: field(&v, "parent_hash"),
        }))
    }
    async fn token(
        &self,
        ctx: &Context<'_>,
        contract_address_hash: String,
    ) -> async_graphql::Result<Option<Token>> {
        let row: Option<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('symbol',symbol,'name',name,'decimals',item->>'decimals','total_supply',item->>'total_supply','holder_count',item->>'holders_count') FROM explorer_tokens WHERE contract=$1",
        )
        .bind(v2::bytes(&contract_address_hash, 20).map_err(|_| "invalid token")?)
        .fetch_optional(ctx.data::<PgPool>()?)
        .await
        .map_err(|_| "database unavailable")?;
        Ok(row.map(|v| Token {
            contract_address_hash,
            symbol: v["symbol"].as_str().map(str::to_owned),
            name: v["name"].as_str().map(str::to_owned),
            decimals: v["decimals"].as_str().map(str::to_owned),
            total_supply: v["total_supply"].as_str().map(str::to_owned),
            holder_count: v["holder_count"].as_str().and_then(|n| n.parse().ok()),
        }))
    }
    async fn logs(
        &self,
        ctx: &Context<'_>,
        transaction_hash: String,
        count: Option<i32>,
    ) -> async_graphql::Result<Vec<Log>> {
        let limit = count.unwrap_or(50).clamp(1, 50) as i64;
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT item FROM explorer_logs WHERE tx_hash=$1 ORDER BY log_index LIMIT $2",
        )
        .bind(v2::bytes(&transaction_hash, 32).map_err(|_| "invalid transaction hash")?)
        .bind(limit)
        .fetch_all(ctx.data::<PgPool>()?)
        .await
        .map_err(|_| "database unavailable")?;
        Ok(rows
            .iter()
            .map(|v| Log {
                transaction_hash: transaction_hash.clone(),
                index: v["index"].as_i64().or(v["log_index"].as_i64()).unwrap_or_default(),
                address_hash: field(&v["address"], "hash"),
                data: field(v, "data"),
                first_topic: v["topics"].get(0).and_then(|t| t.as_str()).map(str::to_owned),
            })
            .collect())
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
        Ok(rows
            .iter()
            .map(|v| Block {
                number: v["height"].as_i64().unwrap_or_default(),
                hash: field(v, "hash"),
                gas_used: field(v, "gas_used"),
                gas_limit: field(v, "gas_limit"),
                timestamp: field(v, "timestamp"),
                miner_hash: v["miner"]["hash"].as_str().map(str::to_owned),
                parent_hash: field(v, "parent_hash"),
            })
            .collect())
    }
    async fn token_transfers(
        &self,
        ctx: &Context<'_>,
        token_contract_address_hash: String,
        count: Option<i32>,
    ) -> async_graphql::Result<Vec<TokenTransfer>> {
        let limit = count.unwrap_or(50).clamp(1, 50) as i64;
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT item FROM explorer_transfers WHERE contract=$1 ORDER BY height DESC,tx_index DESC,log_index DESC LIMIT $2",
        )
        .bind(v2::bytes(&token_contract_address_hash, 20).map_err(|_| "invalid token")?)
        .bind(limit)
        .fetch_all(ctx.data::<PgPool>()?)
        .await
        .map_err(|_| "database unavailable")?;
        Ok(rows.iter().map(transfer).collect())
    }
}
fn transaction_from(v: &Value) -> Transaction {
    Transaction {
        hash: field(v, "hash"),
        block_number: v["block_number"].as_i64().unwrap_or_default(),
        value: field(v, "value"),
        gas_used: field(v, "gas_used"),
        from_address_hash: field(&v["from"], "hash"),
        to_address_hash: v["to"]["hash"].as_str().map(str::to_owned),
        input: field(v, "raw_input"),
        status: field(v, "status"),
        block_hash: field(v, "block_hash"),
        nonce: v["nonce"]
            .as_i64()
            .map(|n| n.to_string())
            .or(v["nonce"].as_str().map(str::to_owned)),
    }
}
async fn load_address(pool: &PgPool, hash: &str) -> async_graphql::Result<Address> {
    let a = v2::bytes(hash, 20).map_err(|_| "invalid address")?;
    let v = v2::address(pool, &a)
        .await
        .map_err(|_| "database unavailable")?;
    let code: Option<String> = sqlx::query_scalar(
        "SELECT cl_hex(runtime_code) FROM current_contract_codes WHERE address=$1",
    )
    .bind(&a)
    .fetch_optional(pool)
    .await
    .map_err(|_| "database unavailable")?;
    Ok(Address {
        hash: field(&v, "hash"),
        fetched_coin_balance: v["coin_balance"].as_str().map(str::to_owned),
        is_contract: v["is_contract"] == true,
        contract_code: code,
    })
}
pub async fn graphql(
    State(q): State<Option<Queries>>,
    Json(request): Json<async_graphql::Request>,
) -> Result<Json<async_graphql::Response>, StatusCode> {
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?.0.pool().clone();
    let schema = Schema::build(Root, EmptyMutation, EmptySubscription)
        .limit_depth(8)
        .limit_complexity(200)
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
    let parse = |k: &str, default: i64| {
        if arg(k).is_empty() {
            Ok(default)
        } else {
            arg(k)
                .parse::<i64>()
                .ok()
                .filter(|v| *v >= 0)
                .ok_or(StatusCode::BAD_REQUEST)
        }
    };
    let page = || -> Result<(i64, i64), StatusCode> {
        Ok((
            parse("offset", 50)?.clamp(1, 1000),
            parse("page", 1)?.clamp(1, 100000),
        ))
    };
    let result=match (arg("module"),arg("action")){
 ("account","balance") if matches!(arg("tag"),""|"latest")=>sqlx::query_scalar::<_,String>("SELECT value::text FROM current_balances WHERE address=$1 AND contract IS NULL").bind(address()?).fetch_optional(p).await.map_err(v2::db)?.map(Value::String),
 ("account","balancemulti")=>{
  let mut items=Vec::new();
  for hash in arg("address").split(',').take(20){
   let value:Option<String>=sqlx::query_scalar("SELECT value::text FROM current_balances WHERE address=$1 AND contract IS NULL").bind(v2::bytes(hash,20)?).fetch_optional(p).await.map_err(v2::db)?;
   items.push(json!({"account":hash,"balance":value}));
  }
  Some(Value::Array(items))
 }
 ("account","tokenbalance") if matches!(arg("tag"),""|"latest")=>sqlx::query_scalar::<_,String>("SELECT value::text FROM current_balances WHERE address=$1 AND contract=$2 AND token_id IS NULL").bind(address()?).bind(v2::bytes(arg("contractaddress"),20)?).fetch_optional(p).await.map_err(v2::db)?.map(Value::String),
 ("account","tokenlist")=>{
  let items=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('balance',value::text,'contractAddress',cl_hex(contract),'name',item->>'name','symbol',item->>'symbol','decimals',item->>'decimals','type',item->>'type') FROM current_balances JOIN explorer_tokens USING(contract) WHERE address=$1 AND value>0 AND token_id IS NULL").bind(address()?).fetch_all(p).await.map_err(v2::db)?;
  Some(Value::Array(items))
 }
 ("account","txlist")=>{
 let (count,page_no)=page()?;
 let items=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('hash',cl_hex(tx_hash),'blockNumber',height::text,'blockHash',cl_hex(block_hash),'timeStamp',extract(epoch FROM timestamp)::bigint::text,'from',cl_hex(from_address),'to',coalesce(cl_hex(to_address),''),'value',value::text,'input',cl_hex(input),'gas',item->>'gas_limit','gasPrice',item->>'gas_price','gasUsed',item->>'gas_used','nonce',item->>'nonce','transactionIndex',tx_index::text,'confirmations',item->>'confirmations','isError',CASE WHEN item->>'status'='ok' THEN '0' ELSE '1' END) FROM explorer_txs WHERE (from_address=$1 OR to_address=$1) AND height BETWEEN $2 AND $3 ORDER BY CASE WHEN $4 THEN height ELSE -height END,CASE WHEN $4 THEN tx_index ELSE -tx_index END LIMIT $5 OFFSET $6")
 .bind(address()?).bind(parse("startblock",0)?).bind(parse("endblock",i64::MAX)?).bind(arg("sort")=="asc").bind(count).bind((page_no-1)*count).fetch_all(p).await.map_err(v2::db)?;
 Some(Value::Array(items))
 }
 ("account","txlistinternal")=>{
 let (count,page_no)=page()?;
 let items=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('blockNumber',height::text,'timeStamp',extract(epoch FROM (item->>'timestamp')::timestamptz)::bigint::text,'hash',cl_hex(tx_hash),'from',cl_hex(from_address),'to',coalesce(cl_hex(to_address),''),'value',value::text,'type',lower(kind),'gasUsed',gas_used::text,'isError',CASE WHEN error IS NULL THEN '0' ELSE '1' END) FROM explorer_internal WHERE (from_address=$1 OR to_address=$1) AND height BETWEEN $2 AND $3 ORDER BY height DESC,tx_index DESC,trace_index DESC LIMIT $4 OFFSET $5")
 .bind(address()?).bind(parse("startblock",0)?).bind(parse("endblock",i64::MAX)?).bind(count).bind((page_no-1)*count).fetch_all(p).await.map_err(v2::db)?;
 Some(Value::Array(items))
 }
 ("account",kind @ ("tokentx"|"tokennfttx"|"token1155tx"))=>{
 let (count,page_no)=page()?;
 let standard=match kind{"tokentx"=>"ERC-20","tokennfttx"=>"ERC-721",_=>"ERC-1155"};
 let items=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('blockNumber',height::text,'timeStamp',extract(epoch FROM timestamp)::bigint::text,'hash',cl_hex(tx_hash),'from',cl_hex(sender),'to',cl_hex(recipient),'contractAddress',cl_hex(contract),'value',amount::text,'tokenID',token_id::text,'tokenName',item->'token'->>'name','tokenSymbol',item->'token'->>'symbol','tokenDecimal',item->'token'->>'decimals') FROM explorer_transfers WHERE (sender=$1 OR recipient=$1) AND standard=$2 AND height BETWEEN $3 AND $4 ORDER BY height DESC,tx_index DESC,log_index DESC LIMIT $5 OFFSET $6")
 .bind(address()?).bind(standard).bind(parse("startblock",0)?).bind(parse("endblock",i64::MAX)?).bind(count).bind((page_no-1)*count).fetch_all(p).await.map_err(v2::db)?;
 Some(Value::Array(items))
 }
 ("account","getminedblocks")=>{
 let (count,page_no)=page()?;
 let items=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('blockNumber',height::text,'timeStamp',extract(epoch FROM timestamp)::bigint::text,'blockReward','0') FROM blocks WHERE canonical AND miner=$1 ORDER BY height DESC LIMIT $2 OFFSET $3")
 .bind(address()?).bind(count).bind((page_no-1)*count).fetch_all(p).await.map_err(v2::db)?;
 Some(Value::Array(items))
 }
 ("account","pendingtxlist")=>{
  let items=sqlx::query_scalar::<_,Value>("SELECT item FROM explorer_pending WHERE item->'from'->>'hash'=$1 OR item->'to'->>'hash'=$1").bind(arg("address").to_ascii_lowercase()).fetch_all(p).await.map_err(v2::db)?;
  Some(Value::Array(items))
 }
 ("contract","getabi")=>sqlx::query_scalar::<_,String>("SELECT abi::text FROM current_verifications WHERE address=$1").bind(address()?).fetch_optional(p).await.map_err(v2::db)?.map(Value::String),
 ("contract","getsourcecode")=>{
  let row:Option<Value>=sqlx::query_scalar("SELECT jsonb_build_array(jsonb_build_object('SourceCode',coalesce(v.sources->(v.settings->>'file')->>'content',''),'ABI',coalesce(v.abi::text,'Contract source code not verified'),'ContractName',coalesce(v.settings->>'contract',''),'CompilerVersion',coalesce(v.compiler,''),'OptimizationUsed',CASE WHEN v.settings->'settings'->>'optimizer' IS NULL THEN '0' ELSE '1' END,'Runs','','ConstructorArguments','','EVMVersion','Default','Library','','LicenseType','','Proxy','0','Implementation','','SwarmSource','')) FROM current_contract_codes c LEFT JOIN current_verifications v USING(address,code_hash) WHERE c.address=$1").bind(address()?).fetch_optional(p).await.map_err(v2::db)?;
  row
 }
 ("contract","getcontractcreation")=>{
  let mut items=Vec::new();
  for hash in arg("contractaddresses").split(',').take(5){
   if let Some(row)=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('contractAddress',cl_hex(contract_address),'contractCreator',cl_hex(from_address),'txHash',cl_hex(tx_hash)) FROM explorer_txs WHERE contract_address=$1 ORDER BY height LIMIT 1").bind(v2::bytes(hash,20)?).fetch_optional(p).await.map_err(v2::db)?{items.push(row);}
  }
  Some(Value::Array(items))
 }
 ("contract","listcontracts")=>{
  let (count,page_no)=page()?;
  let items=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('Address',cl_hex(address),'ContractName',settings->>'contract','ABI',abi::text) FROM current_verifications ORDER BY verified_at DESC LIMIT $1 OFFSET $2").bind(count).bind((page_no-1)*count).fetch_all(p).await.map_err(v2::db)?;
  Some(Value::Array(items))
 }
 ("transaction","gettxreceiptstatus")=>sqlx::query_scalar("SELECT jsonb_build_object('status',r.status::text) FROM receipts r JOIN canonical_transactions USING(block_hash,tx_index) WHERE tx_hash=$1").bind(v2::bytes(arg("txhash"),32)?).fetch_optional(p).await.map_err(v2::db)?,
 ("transaction","getstatus")=>sqlx::query_scalar("SELECT jsonb_build_object('isError',CASE WHEN r.status=0 THEN '1' ELSE '0' END,'errDescription',CASE WHEN r.status=0 THEN 'execution failed' ELSE '' END) FROM receipts r JOIN canonical_transactions USING(block_hash,tx_index) WHERE tx_hash=$1").bind(v2::bytes(arg("txhash"),32)?).fetch_optional(p).await.map_err(v2::db)?,
 ("transaction","gettxinfo")=>sqlx::query_scalar("SELECT item FROM explorer_txs WHERE tx_hash=$1").bind(v2::bytes(arg("txhash"),32)?).fetch_optional(p).await.map_err(v2::db)?,
 ("logs","getLogs")=>{
  let items=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('address',cl_hex(emitter),'topics',item->'topics','data',item->'data','blockNumber','0x'||to_hex(height),'transactionHash',item->'transaction_hash','logIndex','0x'||to_hex(log_index)) FROM explorer_logs WHERE ($1::bytea IS NULL OR emitter=$1) AND height BETWEEN $2 AND $3 ORDER BY height,tx_index,log_index LIMIT 1000")
  .bind(if arg("address").is_empty(){None}else{Some(v2::bytes(arg("address"),20)?)})
  .bind(parse_block(arg("fromBlock"))?).bind(parse_block(arg("toBlock"))?).fetch_all(p).await.map_err(v2::db)?;
  Some(Value::Array(items))
 }
 ("stats","ethsupply")|("stats","coinsupply")=>sqlx::query_scalar::<_,String>("SELECT coalesce(sum(value),0)::text FROM current_balances WHERE contract IS NULL").fetch_optional(p).await.map_err(v2::db)?.map(Value::String),
 ("stats","ethprice")|("stats","coinprice")=>sqlx::query_scalar("SELECT jsonb_build_object('ethusd',closing_price::text,'ethusd_timestamp',extract(epoch FROM day::timestamp)::bigint::text) FROM native_market_history ORDER BY day DESC LIMIT 1").fetch_optional(p).await.map_err(v2::db)?,
 ("stats","dailytx")|("stats","dailytransactions")=>{
  let items=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('unixTimeStamp',extract(epoch FROM day)::bigint,'transactionCount',n) FROM (SELECT date_trunc('day',b.timestamp) AS day, count(*) AS n FROM blocks b JOIN canonical_transactions c ON c.block_hash=b.hash WHERE b.canonical GROUP BY 1 ORDER BY 1 DESC LIMIT 100) d").fetch_all(p).await.map_err(v2::db)?;
  Some(Value::Array(items))
 }
 ("proxy","eth_getBlockByNumber")=>{
  let height=if arg("tag").is_empty()||arg("tag")=="latest"{sqlx::query_scalar::<_,i64>("SELECT live_height FROM chain_state").fetch_optional(p).await.map_err(v2::db)?.unwrap_or(0)}else{i64::from_str_radix(arg("tag").trim_start_matches("0x"),16).unwrap_or(0)};
  let block:Option<Value>=sqlx::query_scalar("SELECT item FROM explorer_blocks WHERE canonical AND height=$1").bind(height).fetch_optional(p).await.map_err(v2::db)?;
  return Ok(Json(json!({"jsonrpc":"2.0","id":1,"result":block})))
 }
 ("stats","tokensupply")=>sqlx::query_scalar::<_,String>("SELECT total_supply::text FROM tokens WHERE contract=$1").bind(v2::bytes(arg("contractaddress"),20)?).fetch_optional(p).await.map_err(v2::db)?.map(Value::String),
 ("block","getblockreward")=>{
  let height=parse("blockno",-1)?;
  sqlx::query_scalar("SELECT jsonb_build_object('blockNumber',height::text,'timeStamp',extract(epoch FROM timestamp)::bigint::text,'blockMiner',cl_hex(miner),'blockReward','0','uncles','[]'::jsonb,'uncleInclusionReward','0') FROM blocks WHERE canonical AND height=$1").bind(height).fetch_optional(p).await.map_err(v2::db)?
 }
 ("block","getblockcountdown")=>{
  let height=parse("blockno",0)?;
  sqlx::query_scalar("SELECT jsonb_build_object('CurrentBlock',live_height::text,'CountdownBlock', $1::text,'RemainingBlock',greatest(0,$1-live_height)::text,'EstimateTimeInSec','0') FROM chain_state").bind(height).fetch_optional(p).await.map_err(v2::db)?
 }
 ("block","getblocknobytime")=>{
  let ts=parse("timestamp",0)?;
  let row=if arg("closest")=="before"{
   sqlx::query_scalar::<_,String>("SELECT height::text FROM blocks WHERE canonical AND timestamp<=to_timestamp($1) ORDER BY timestamp DESC LIMIT 1").bind(ts).fetch_optional(p).await
  }else{
   sqlx::query_scalar::<_,String>("SELECT height::text FROM blocks WHERE canonical AND timestamp>=to_timestamp($1) ORDER BY timestamp ASC LIMIT 1").bind(ts).fetch_optional(p).await
  };
  row.map_err(v2::db)?.map(Value::String)
 }
 ("token","gettoken")|("token","tokeninfo")=>sqlx::query_scalar("SELECT jsonb_build_array(jsonb_build_object('contractAddress',item->>'address_hash','tokenName',name,'symbol',symbol,'divisor',item->>'decimals','tokenType',standard,'totalSupply',item->>'total_supply','holdersCount',item->>'holders_count')) FROM explorer_tokens WHERE contract=$1").bind(v2::bytes(arg("contractaddress"),20)?).fetch_optional(p).await.map_err(v2::db)?,
 ("token","tokenholdercount")=>sqlx::query_scalar::<_,String>("SELECT count(DISTINCT address)::text FROM current_balances WHERE contract=$1 AND value>0").bind(v2::bytes(arg("contractaddress"),20)?).fetch_optional(p).await.map_err(v2::db)?.map(Value::String),
 ("block","eth_block_number")|("proxy","eth_blockNumber")=>{
 let n:Option<String>=sqlx::query_scalar("SELECT '0x'||to_hex(live_height) FROM chain_state WHERE live_height IS NOT NULL").fetch_optional(p).await.map_err(v2::db)?;
 return Ok(Json(json!({"jsonrpc":"2.0","id":1,"result":n})))
 }
 ("proxy","eth_getBalance")=>{
  let value:Option<String>=sqlx::query_scalar("SELECT '0x'||to_hex(value::numeric) FROM current_balances WHERE address=$1 AND contract IS NULL").bind(v2::bytes(arg("address"),20)?).fetch_optional(p).await.map_err(v2::db)?;
  return Ok(Json(json!({"jsonrpc":"2.0","id":1,"result":value})))
 }
 ("proxy","eth_getCode")=>{
  let code:Option<String>=sqlx::query_scalar("SELECT cl_hex(runtime_code) FROM current_contract_codes WHERE address=$1").bind(v2::bytes(arg("address"),20)?).fetch_optional(p).await.map_err(v2::db)?;
  return Ok(Json(json!({"jsonrpc":"2.0","id":1,"result":code.unwrap_or_else(|| "0x".into())})))
 }
 ("proxy","eth_getTransactionByHash")=>{
  let tx:Option<Value>=sqlx::query_scalar("SELECT jsonb_build_object('hash',item->'hash','blockHash',item->'block_hash','blockNumber','0x'||to_hex(height),'from',item->'from'->>'hash','to',item->'to'->>'hash','value','0x'||to_hex(value::numeric),'input',item->'raw_input','nonce','0x'||to_hex((item->>'nonce')::bigint)) FROM explorer_txs WHERE tx_hash=$1").bind(v2::bytes(arg("txhash").if_empty(arg("hash")),32)?).fetch_optional(p).await.map_err(v2::db)?;
  return Ok(Json(json!({"jsonrpc":"2.0","id":1,"result":tx})))
 }
 ("block","eth_getBlockByNumber")=>{
  let height=parse_block(arg("tag").trim_start_matches("0x")).unwrap_or(0);
  let block:Option<Value>=sqlx::query_scalar("SELECT item FROM explorer_blocks WHERE canonical AND height=$1").bind(height).fetch_optional(p).await.map_err(v2::db)?;
  return Ok(Json(json!({"jsonrpc":"2.0","id":1,"result":block})))
 }
 ("proxy","eth_getTransactionReceipt")=>{
  let rec:Option<Value>=sqlx::query_scalar("SELECT jsonb_build_object('transactionHash',cl_hex(tx_hash),'blockHash',cl_hex(block_hash),'status','0x'||to_hex(r.status),'gasUsed','0x'||to_hex(r.gas_used::bigint)) FROM receipts r JOIN canonical_transactions USING(block_hash,tx_index) WHERE tx_hash=$1").bind(v2::bytes(arg("txhash").if_empty(arg("hash")),32)?).fetch_optional(p).await.map_err(v2::db)?;
  return Ok(Json(json!({"jsonrpc":"2.0","id":1,"result":rec})))
 }
 _=>return fail("Unsupported module or action")
 };
    match result {
        Some(v) => Ok(Json(json!({"status":"1","message":"OK","result":v}))),
        None => fail("No indexed record"),
    }
}
fn parse_block(s: &str) -> Result<i64, StatusCode> {
    if s.is_empty() || s == "latest" {
        return Ok(i64::MAX);
    }
    if let Some(hex) = s.strip_prefix("0x") {
        i64::from_str_radix(hex, 16).map_err(|_| StatusCode::BAD_REQUEST)
    } else {
        s.parse().map_err(|_| StatusCode::BAD_REQUEST)
    }
}
trait IfEmpty {
    fn if_empty<'a>(&'a self, other: &'a str) -> &'a str;
}
impl IfEmpty for str {
    fn if_empty<'a>(&'a self, other: &'a str) -> &'a str {
        if self.is_empty() { other } else { self }
    }
}
