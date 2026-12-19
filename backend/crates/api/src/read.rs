//! Limit node access to a fixed endpoint and verified view/pure calls.
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chainloom_chain::{Address, B256, hex};
use chainloom_query::{Queries, decode};
use serde_json::{Value, json};
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::Semaphore;

static SLOTS: Semaphore = Semaphore::const_new(8);
static NODE: LazyLock<Option<chainloom_rpc::AlloyProvider>> = LazyLock::new(|| {
    std::env::var("READ_RPC_URL")
        .ok()
        .filter(|v| !v.is_empty())
        .and_then(|v| chainloom_rpc::AlloyProvider::http(&v).ok())
});
pub async fn call(
    State(q): State<Option<Queries>>,
    Path(contract): Path<String>,
    Json(req): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    let node = NODE.as_ref().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    let permit = SLOTS
        .try_acquire()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let addr = contract.parse::<Address>().map_err(|_| invalid)?;
    let input = req["data"]
        .as_str()
        .filter(|s| s.len() <= 8194 && s.starts_with("0x"))
        .ok_or(invalid)?;
    let data = hex::decode(input).map_err(|_| invalid)?;
    let q = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let (hash,abi):(Vec<u8>,Value)=sqlx::query_as("SELECT live_hash,abi FROM chain_state CROSS JOIN current_verifications WHERE address=$1 AND live_hash IS NOT NULL").bind(addr.as_slice()).fetch_optional(q.0.pool()).await.map_err(super::v2::db)?.ok_or(StatusCode::NOT_FOUND)?;
    let decode = decode::reader(abi, &data).ok_or(invalid)?;
    let block = B256::from_slice(&hash);
    let output = tokio::time::timeout(Duration::from_secs(6), node.call(addr, block, input))
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    drop(permit);
    let result = decode(&output).ok_or(invalid)?;
    Ok(Json(
        json!({"block_hash":block,"result":result,"raw":hex::encode_prefixed(output)}),
    ))
}
