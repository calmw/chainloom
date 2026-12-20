//! Browser JSON-RPC proxy. Nodes often omit CORS headers, so the frontend talks here.
use axum::{Json, http::StatusCode};
use serde_json::{Value, json};
use std::time::Duration;

const ALLOWED: &[&str] = &[
    "eth_blockNumber",
    "eth_call",
    "eth_chainId",
    "eth_estimateGas",
    "eth_feeHistory",
    "eth_gasPrice",
    "eth_getBalance",
    "eth_getBlockByHash",
    "eth_getBlockByNumber",
    "eth_getCode",
    "eth_getLogs",
    "eth_getTransactionByHash",
    "eth_getTransactionCount",
    "eth_getTransactionReceipt",
    "eth_getStorageAt",
    "eth_maxPriorityFeePerGas",
    "eth_syncing",
    "eth_blobBaseFee",
    "eth_getBlockReceipts",
    "net_version",
];
const WRITE: &[&str] = &["eth_sendRawTransaction"];

pub async fn handle(Json(body): Json<Value>) -> Result<Json<Value>, StatusCode> {
    dispatch(body, true).await
}

pub async fn legacy(
    axum::extract::Path(method): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    if body.as_array().is_some() {
        return Ok(Json(json!({
            "jsonrpc": "2.0",
            "id": body.get("id").cloned().unwrap_or(Value::Null),
            "error": {"code": -32600, "message": "batch not supported"}
        })));
    }
    let expected = match method.as_str() {
        "eth-call" => "eth_call",
        "eth-get-balance" => "eth_getBalance",
        "eth-get-storage-at" => "eth_getStorageAt",
        "eth-send-raw-transaction" => "eth_sendRawTransaction",
        "eth-block-number" => "eth_blockNumber",
        "eth-get-logs" => "eth_getLogs",
        _ => return Err(StatusCode::NOT_FOUND),
    };
    if body["method"].as_str() != Some(expected) {
        return Ok(Json(json!({
            "jsonrpc": "2.0",
            "id": body.get("id").cloned().unwrap_or(Value::Null),
            "error": {"code": -32600, "message": "method mismatch"}
        })));
    }
    dispatch(body, true).await
}

async fn dispatch(body: Value, allow_write: bool) -> Result<Json<Value>, StatusCode> {
    let url = std::env::var("READ_RPC_URL")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var("RPC_URL").ok().filter(|v| !v.is_empty()))
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    if let Some(items) = body.as_array() {
        if items.is_empty() || items.len() > 20 {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(forward(&url, item, allow_write).await?);
        }
        return Ok(Json(Value::Array(out)));
    }
    Ok(Json(forward(&url, &body, allow_write).await?))
}

async fn forward(url: &str, req: &Value, allow_write: bool) -> Result<Value, StatusCode> {
    let method = req["method"]
        .as_str()
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    if !ALLOWED.contains(&method) && !(allow_write && WRITE.contains(&method)) {
        return Ok(json!({
            "jsonrpc": "2.0",
            "id": req.get("id").cloned().unwrap_or(Value::Null),
            "error": {"code": -32601, "message": "method not allowed"}
        }));
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let response = client
        .post(url)
        .json(req)
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    if !response.status().is_success() {
        return Err(StatusCode::BAD_GATEWAY);
    }
    response
        .json()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)
}
