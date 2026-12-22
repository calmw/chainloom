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
    let queries = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let address: Address = address
        .parse()
        .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    if !matches!(
        method.as_str(),
        "flattened-code"
            | "standard-input"
            | "multi-part"
            | "sourcify"
            | "vyper-code"
            | "vyper-multi-part"
            | "vyper-standard-input"
            | "stylus-code"
            | "stylus-github-repository"
            | "proxy"
    ) {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let url = std::env::var("VERIFIER_URL").unwrap_or_else(|_| "http://127.0.0.1:8082".into());
    let token = std::env::var("VERIFIER_TOKEN").map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let payload = match method.as_str() {
        "standard-input" | "multi-part" | "vyper-standard-input" | "vyper-multi-part" => {
            let mut payload = standard_input(&address, headers, request).await?;
            if method.starts_with("vyper") {
                payload["language"] = json!("vyper");
                if payload["file"]
                    .as_str()
                    .is_some_and(|f| f.ends_with(".sol"))
                {
                    payload["file"] = json!(vyper_file(&payload));
                }
            }
            payload
        }
        "vyper-code" => {
            let body = axum::body::to_bytes(request.into_body(), 512 * 1024)
                .await
                .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
            let mut payload = flattened(&address, &body)?;
            payload["file"] = json!("Contract.vy");
            payload["language"] = json!("vyper");
            payload["sources"] = json!({"Contract.vy": payload["sources"]["Contract.sol"]});
            payload
        }
        "sourcify" => sourcify_payload(&queries, &address).await?,
        "stylus-code" | "stylus-github-repository" => {
            let body = axum::body::to_bytes(request.into_body(), 512 * 1024)
                .await
                .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
            stylus_payload(
                &queries,
                &address,
                &body,
                method == "stylus-github-repository",
            )
            .await?
        }
        "proxy" => proxy_payload(&queries, &address).await?,
        _ => {
            let body = axum::body::to_bytes(request.into_body(), 512 * 1024)
                .await
                .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
            flattened(&address, &body)?
        }
    };
    let topic = format!("addresses:{address:#x}");
    let _ = bus.send(Arc::new((
        topic.clone(),
        "eth_bytecode_db_lookup_started".into(),
        json!({}),
    )));
    tokio::spawn(async move {
        let published = payload.clone();
        let result = if payload.get("deployed_bytecode").is_some() {
            record(&url, &token, payload).await
        } else {
            compile(&url, &token, payload).await
        };
        if result.is_ok() {
            let _ = publish_sourcify(&published).await;
        }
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

async fn record(url: &str, token: &str, payload: Value) -> Result<(), String> {
    post_verifier(url, token, "/api/v1/record-match", payload).await
}

pub async fn verify_proxy_now(q: &Queries, address: &str) -> Result<(), StatusCode> {
    let parsed: Address = address
        .parse()
        .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    let payload = proxy_payload(q, &parsed).await?;
    let url = std::env::var("VERIFIER_URL").unwrap_or_else(|_| "http://127.0.0.1:8082".into());
    let token = std::env::var("VERIFIER_TOKEN").map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    record(&url, &token, payload)
        .await
        .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)
}

async fn post_verifier(url: &str, token: &str, path: &str, payload: Value) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "verifier unavailable".to_string())?;
    let response = client
        .post(format!("{}{path}", url.trim_end_matches('/')))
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

async fn sourcify_payload(q: &Queries, address: &Address) -> Result<Value, StatusCode> {
    let pool = q.0.pool();
    let chain: String = sqlx::query_scalar("SELECT chain_id::text FROM chain_state")
        .fetch_one(pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let base = std::env::var("SOURCIFY_SERVER_URL")
        .unwrap_or_else(|_| "https://sourcify.dev/server".into());
    let url = format!(
        "{}/v2/contract/{chain}/{address:#x}?fields=sources,abi,compilation,runtimeBytecode",
        base.trim_end_matches('/')
    );
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let body: Value = client
        .get(url)
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?
        .json()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let runtime = body["runtimeBytecode"]["onchainBytecode"]
        .as_str()
        .or_else(|| body["runtimeBytecode"].as_str())
        .ok_or(StatusCode::NOT_FOUND)?;
    let mut sources = serde_json::Map::new();
    if let Some(map) = body["sources"].as_object() {
        for (name, value) in map {
            let content = value["content"]
                .as_str()
                .or_else(|| value.as_str())
                .unwrap_or("");
            sources.insert(name.clone(), json!(content));
        }
    }
    if sources.is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(json!({
        "address": format!("{address:#x}"),
        "language": language_name(body["compilation"]["language"].as_str().unwrap_or("solidity")),
        "compiler": body["compilation"]["compilerVersion"].as_str().unwrap_or("sourcify"),
        "sources": sources,
        "abi": body["abi"].clone(),
        "settings": body["compilation"].clone(),
        "deployed_bytecode": runtime,
        "provider": "sourcify"
    }))
}

async fn stylus_payload(
    q: &Queries,
    address: &Address,
    body: &[u8],
    github: bool,
) -> Result<Value, StatusCode> {
    let req: Value = serde_json::from_slice(body).unwrap_or(json!({}));
    let runtime: Vec<u8> =
        sqlx::query_scalar("SELECT runtime_code FROM current_contract_codes WHERE address=$1")
            .bind(crate::v2::bytes(&format!("{address:#x}"), 20)?)
            .fetch_optional(q.0.pool())
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .ok_or(StatusCode::NOT_FOUND)?;
    if !runtime.starts_with(&[0xef, 0xf0, 0x00, 0x00]) {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let sources = if github {
        github_sources(&req).await?
    } else {
        json!({"lib.rs": req["source_code"].as_str().unwrap_or("")})
    };
    Ok(json!({
        "address": format!("{address:#x}"),
        "language": "stylus_rust",
        "compiler": req["cargo_stylus_version"].as_str().or(req["compiler_version"].as_str()).unwrap_or("stylus"),
        "sources": sources,
        "abi": [],
        "settings": {
            "contract": req["contract_name"].as_str().unwrap_or("Contract"),
            "repository_url": req["repository_url"],
            "commit": req["commit"],
            "path_prefix": req["path_prefix"]
        },
        "deployed_bytecode": format!("0x{}", chainloom_chain::hex::encode(&runtime)),
        "provider": "stylus-runtime"
    }))
}

async fn github_sources(req: &Value) -> Result<Value, StatusCode> {
    let repo = req["repository_url"]
        .as_str()
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let commit = req["commit"]
        .as_str()
        .or(req["commit_hash"].as_str())
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let prefix = req["path_prefix"].as_str().unwrap_or("").trim_matches('/');
    let (owner, name) = github_repo(repo).ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    if commit.is_empty() || commit.len() > 64 || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let mut sources = serde_json::Map::new();
    for file in ["Cargo.toml", "src/lib.rs", "src/main.rs"] {
        let path = if prefix.is_empty() {
            file.to_string()
        } else {
            format!("{prefix}/{file}")
        };
        let url = format!("https://raw.githubusercontent.com/{owner}/{name}/{commit}/{path}");
        if let Ok(response) = client.get(url).send().await
            && response.status().is_success()
            && let Ok(text) = response.text().await
            && text.len() <= 256 * 1024
        {
            sources.insert(path, json!(text));
        }
    }
    if sources.is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Value::Object(sources))
}

fn github_repo(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.trim_matches('/').split('/');
    let owner = parts.next()?.to_string();
    let name = parts.next()?.trim_end_matches(".git").to_string();
    if owner.is_empty()
        || name.is_empty()
        || !owner
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return None;
    }
    Some((owner, name))
}

fn language_name(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "vyper" => "vyper",
        "stylus" | "stylus_rust" => "stylus_rust",
        "yul" => "yul",
        _ => "solidity",
    }
}

fn vyper_file(payload: &Value) -> String {
    payload["sources"]
        .as_object()
        .and_then(|sources| sources.keys().find(|k| k.ends_with(".vy")).cloned())
        .unwrap_or_else(|| "Contract.vy".into())
}

async fn proxy_payload(q: &Queries, address: &Address) -> Result<Value, StatusCode> {
    let pool = q.0.pool();
    let mut info = crate::v2::address(pool, &crate::v2::bytes(&format!("{address:#x}"), 20)?)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    crate::proxy::enrich_address(pool, &mut info).await;
    let implementation = info["implementations"][0]["address_hash"]
        .as_str()
        .or_else(|| info["implementations"][0]["hash"].as_str())
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let verified: Option<(String, Value, Value, String)> = sqlx::query_as(
        "SELECT compiler, sources, abi, language FROM current_verifications WHERE address=$1",
    )
    .bind(crate::v2::bytes(implementation, 20)?)
    .fetch_optional(pool)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let (compiler, sources, abi, language) = verified.ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let runtime: Vec<u8> =
        sqlx::query_scalar("SELECT runtime_code FROM current_contract_codes WHERE address=$1")
            .bind(crate::v2::bytes(&format!("{address:#x}"), 20)?)
            .fetch_optional(pool)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .ok_or(StatusCode::NOT_FOUND)?;
    let source_map = sources
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(k, v)| (k.clone(), json!(v["content"].as_str().unwrap_or(""))))
                .collect::<serde_json::Map<_, _>>()
        })
        .unwrap_or_default();
    Ok(json!({
        "address": format!("{address:#x}"),
        "language": language_name(&language),
        "compiler": compiler,
        "sources": source_map,
        "abi": abi,
        "settings": {"implementation": implementation, "proxy": true},
        "deployed_bytecode": format!("0x{}", chainloom_chain::hex::encode(&runtime)),
        "provider": "proxy-implementation"
    }))
}

async fn publish_sourcify(payload: &Value) -> Result<(), String> {
    if !matches!(
        std::env::var("SOURCIFY_PUBLISH").as_deref(),
        Ok("true" | "1")
    ) {
        return Ok(());
    }
    let address = payload["address"].as_str().ok_or("missing address")?;
    let chain = payload["chain_id"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| std::env::var("CHAIN_ID").ok())
        .ok_or("missing chain id")?;
    let compiler = payload["compiler_version"]
        .as_str()
        .or_else(|| payload["compiler"].as_str())
        .unwrap_or("0.8.30");
    let mut sources = serde_json::Map::new();
    if let Some(map) = payload["sources"].as_object() {
        for (name, value) in map {
            let content = value["content"]
                .as_str()
                .or_else(|| value.as_str())
                .unwrap_or("");
            sources.insert(name.clone(), json!({"content": content}));
        }
    }
    if sources.is_empty() {
        return Ok(());
    }
    let language = match payload["language"].as_str().unwrap_or("solidity") {
        "vyper" => "Vyper",
        "yul" => "Yul",
        _ => "Solidity",
    };
    let settings = payload
        .get("settings")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| {
            json!({
                "optimizer": {
                    "enabled": payload["optimizer_runs"].as_u64().is_some(),
                    "runs": payload["optimizer_runs"].as_u64().unwrap_or(200)
                }
            })
        });
    let mut body = json!({
        "stdJsonInput": {
            "language": language,
            "sources": sources,
            "settings": settings
        },
        "compilerVersion": compiler.trim_start_matches('v')
    });
    if let (Some(file), Some(name)) = (payload["file"].as_str(), payload["contract"].as_str())
        && !file.is_empty()
        && !name.is_empty()
    {
        body["contractIdentifier"] = json!(format!("{file}:{name}"));
    }
    let base = std::env::var("SOURCIFY_SERVER_URL")
        .unwrap_or_else(|_| "https://sourcify.dev/server".into());
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|err| err.to_string())?;
    let response = client
        .post(format!(
            "{}/v2/verify/{chain}/{address}",
            base.trim_end_matches('/')
        ))
        .json(&body)
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if response.status().is_success() || response.status().as_u16() == 202 {
        Ok(())
    } else {
        Err(format!("sourcify publish failed: {}", response.status()))
    }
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
    let mut optimizer_runs = None;
    let mut evm_version = None;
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
                read_standard_json(
                    &bytes,
                    &mut sources,
                    &mut name,
                    &mut compiler_version,
                    &mut optimizer_runs,
                    &mut evm_version,
                    false,
                )?;
            }
        }
    } else {
        let body = axum::body::to_bytes(request.into_body(), 512 * 1024)
            .await
            .map_err(|_| invalid)?;
        read_standard_json(
            &body,
            &mut sources,
            &mut name,
            &mut compiler_version,
            &mut optimizer_runs,
            &mut evm_version,
            true,
        )?;
    }
    if sources.is_empty() {
        return Err(invalid);
    }
    let file = source_file(&sources, &name);
    Ok(json!({
        "address": format!("{address:#x}"),
        "file": file,
        "contract": name,
        "sources": sources,
        "optimizer_runs": optimizer_runs,
        "compiler_version": compiler_version,
        "evm_version": evm_version
    }))
}

fn read_standard_json(
    bytes: &[u8],
    sources: &mut BTreeMap<String, String>,
    name: &mut String,
    compiler_version: &mut Option<String>,
    optimizer_runs: &mut Option<u64>,
    evm_version: &mut Option<String>,
    take_name: bool,
) -> Result<(), StatusCode> {
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    let input: Value = serde_json::from_slice(bytes).map_err(|_| invalid)?;
    let files = input["sources"].as_object().ok_or(invalid)?;
    for (path, item) in files {
        let content = item["content"].as_str().ok_or(invalid)?;
        sources.insert(path.clone(), content.to_string());
    }
    if take_name && let Some(contract) = input["contract_name"].as_str().filter(|v| !v.is_empty()) {
        *name = contract.to_string();
    }
    if compiler_version.is_none()
        && let Some(version) = input["compiler_version"].as_str().filter(|v| !v.is_empty())
    {
        *compiler_version = Some(version.to_string());
    }
    if input["settings"]["optimizer"]["enabled"].as_bool() == Some(true) {
        *optimizer_runs = input["settings"]["optimizer"]["runs"]
            .as_u64()
            .or(Some(200));
    }
    if let Some(evm) = input["settings"]["evmVersion"]
        .as_str()
        .filter(|v| !v.is_empty())
    {
        *evm_version = Some(evm.to_string());
    }
    Ok(())
}

fn source_file(sources: &BTreeMap<String, String>, contract: &str) -> String {
    let needle = format!("contract {contract}");
    sources
        .iter()
        .find(|(_, content)| content.contains(&needle))
        .map(|(path, _)| path.clone())
        .or_else(|| sources.keys().next().cloned())
        .unwrap_or_else(|| "Contract.sol".into())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_repo_parses_https_urls() {
        assert_eq!(
            github_repo("https://github.com/offchainlabs/cargo-stylus"),
            Some(("offchainlabs".into(), "cargo-stylus".into()))
        );
        assert_eq!(
            github_repo("https://github.com/user/repo.git/"),
            Some(("user".into(), "repo".into()))
        );
        assert!(github_repo("https://example.com/user/repo").is_none());
        assert!(github_repo("https://github.com/").is_none());
    }

    #[test]
    fn language_name_normalizes_providers() {
        assert_eq!(language_name("Vyper"), "vyper");
        assert_eq!(language_name("Stylus"), "stylus_rust");
        assert_eq!(language_name("Yul"), "yul");
        assert_eq!(language_name("Solidity"), "solidity");
    }

    #[test]
    fn vyper_file_prefers_vy_suffix() {
        let payload = json!({
            "sources": {
                "Ignored.sol": "ignored",
                "Token.vy": "code"
            }
        });
        assert_eq!(vyper_file(&payload), "Token.vy");
        assert_eq!(
            vyper_file(&json!({"sources": {"Only.sol": "x"}})),
            "Contract.vy"
        );
    }

    #[test]
    fn standard_json_keeps_compiler_settings() {
        let mut sources = BTreeMap::new();
        let mut name = "Contract".into();
        let mut compiler = None;
        let mut runs = None;
        let mut evm = None;
        read_standard_json(
            br#"{"contract_name":"CacheMulti","compiler_version":"v0.8.30+commit.73712a01","sources":{"Lib.sol":{"content":"library CacheLib {}"},"CacheMulti.sol":{"content":"contract CacheMulti {}"}},"settings":{"optimizer":{"enabled":true,"runs":200},"evmVersion":"paris"}}"#,
            &mut sources,
            &mut name,
            &mut compiler,
            &mut runs,
            &mut evm,
            true,
        )
        .unwrap();
        assert_eq!(name, "CacheMulti");
        assert_eq!(compiler.as_deref(), Some("v0.8.30+commit.73712a01"));
        assert_eq!(runs, Some(200));
        assert_eq!(evm.as_deref(), Some("paris"));
        assert_eq!(source_file(&sources, &name), "CacheMulti.sol");
    }
}
