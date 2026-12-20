//! Public verification entry. Compilation stays in the isolated verifier process.
use super::channels::Bus;
use axum::{
    Json,
    extract::{FromRequest, Multipart, Path, Request, State},
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
};
use chainloom_chain::Address;
use chainloom_query::Queries;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

pub async fn submit(
    State(q): State<Option<Queries>>,
    axum::Extension(bus): axum::Extension<Bus>,
    Path((address, method)): Path<(String, String)>,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<Value>, StatusCode> {
    let _ = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let address: Address = address
        .parse()
        .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    if !matches!(method.as_str(), "flattened-code" | "standard-input") {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let url = std::env::var("VERIFIER_URL").unwrap_or_else(|_| "http://127.0.0.1:8082".into());
    let token = std::env::var("VERIFIER_TOKEN").map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let payload = if method == "standard-input" {
        standard_input(&address, headers, request).await?
    } else {
        let body = axum::body::to_bytes(request.into_body(), 512 * 1024)
            .await
            .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
        flattened(&address, &body)?
    };
    let topic = format!("addresses:{address:#x}");
    let _ = bus.send(Arc::new((
        topic.clone(),
        "eth_bytecode_db_lookup_started".into(),
        json!({}),
    )));
    tokio::spawn(async move {
        let result = compile(&url, &token, payload).await;
        let payload = match result {
            Ok(()) => json!({"status":"success"}),
            Err(message) => json!({"status":"error","errors":{"contract_source_code":[message]}}),
        };
        let event = if payload["status"] == "success" {
            "smart_contract_was_verified"
        } else {
            "smart_contract_was_not_verified"
        };
        let _ = bus.send(Arc::new((topic.clone(), event.into(), json!({}))));
        let _ = bus.send(Arc::new((topic, "verification_result".into(), payload)));
    });
    Ok(Json(
        json!({"message":"Smart-contract verification started"}),
    ))
}

async fn compile(url: &str, token: &str, payload: Value) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "verifier unavailable".to_string())?;
    let response = client
        .post(format!("{}/api/v1/verify", url.trim_end_matches('/')))
        .bearer_auth(token)
        .json(&payload)
        .send()
        .await
        .map_err(|_| "verifier unavailable".to_string())?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err("compiler rejected the submitted source".into())
    }
}

fn flattened(address: &Address, body: &[u8]) -> Result<Value, StatusCode> {
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    let req: Value = serde_json::from_slice(body).map_err(|_| invalid)?;
    let source = req["source_code"].as_str().ok_or(invalid)?;
    let name = req["contract_name"].as_str().unwrap_or("Contract");
    Ok(json!({
        "address": format!("{address:#x}"),
        "file": "Contract.sol",
        "contract": name,
        "sources": {"Contract.sol": source},
        "optimizer_runs": optimizer_runs(&req),
        "compiler_version": req["compiler_version"].as_str(),
        "evm_version": req["evm_version"].as_str()
    }))
}

async fn standard_input(
    address: &Address,
    headers: HeaderMap,
    request: Request,
) -> Result<Value, StatusCode> {
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    let mut name = "Contract".to_string();
    let mut compiler_version = None;
    let mut sources = BTreeMap::new();
    if headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("multipart/form-data"))
    {
        let mut form = Multipart::from_request(request, &())
            .await
            .map_err(|_| invalid)?;
        while let Some(field) = form.next_field().await.map_err(|_| invalid)? {
            let key = field.name().unwrap_or("").to_string();
            let bytes = field.bytes().await.map_err(|_| invalid)?;
            if key == "contract_name" {
                name = String::from_utf8_lossy(&bytes).into_owned();
            } else if key == "compiler_version" {
                compiler_version = Some(String::from_utf8_lossy(&bytes).into_owned());
            } else if key == "files" || key == "files[]" {
                extract_sources(&bytes, &mut sources)?;
            }
        }
    } else {
        let body = axum::body::to_bytes(request.into_body(), 512 * 1024)
            .await
            .map_err(|_| invalid)?;
        extract_sources(&body, &mut sources)?;
    }
    if sources.is_empty() {
        return Err(invalid);
    }
    let file = sources.keys().next().cloned().ok_or(invalid)?;
    Ok(json!({
        "address": format!("{address:#x}"),
        "file": file,
        "contract": name,
        "sources": sources,
        "optimizer_runs": null,
        "compiler_version": compiler_version,
        "evm_version": null
    }))
}

fn extract_sources(bytes: &[u8], sources: &mut BTreeMap<String, String>) -> Result<(), StatusCode> {
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    let input: Value = serde_json::from_slice(bytes).map_err(|_| invalid)?;
    let files = input["sources"].as_object().ok_or(invalid)?;
    for (path, item) in files {
        let content = item["content"].as_str().ok_or(invalid)?;
        sources.insert(path.clone(), content.to_string());
    }
    Ok(())
}

fn optimizer_runs(req: &Value) -> Option<u64> {
    req["is_optimization_enabled"]
        .as_bool()
        .unwrap_or(false)
        .then(|| {
            req["optimization_runs"]
                .as_str()
                .and_then(|v| v.parse().ok())
                .or(req["optimization_runs"].as_u64())
                .unwrap_or(200)
        })
}
