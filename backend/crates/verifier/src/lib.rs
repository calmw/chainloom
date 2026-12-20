//! Solidity standard JSON, exact deployed bytecode only. No network imports or shell.
use anyhow::{Context, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use chainloom_chain::{Address, hex, keccak256};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{collections::BTreeMap, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
    time::timeout,
};

#[derive(Clone)]
struct Service {
    pool: PgPool,
    compiler: String,
    version: String,
    token: String,
    slots: Arc<Semaphore>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    address: Address,
    file: String,
    contract: String,
    sources: BTreeMap<String, String>,
    optimizer_runs: Option<u32>,
    compiler_version: Option<String>,
    evm_version: Option<String>,
    #[serde(default)]
    language: Option<String>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordMatch {
    address: Address,
    language: String,
    compiler: String,
    sources: BTreeMap<String, String>,
    abi: Value,
    settings: Value,
    deployed_bytecode: String,
    provider: String,
}

pub async fn router(pool: PgPool, compiler: String, token: String) -> anyhow::Result<Router> {
    ensure!(
        token.len() >= 24,
        "VERIFIER_TOKEN must have at least 24 characters"
    );
    let version = timeout(
        Duration::from_secs(5),
        Command::new(&compiler)
            .arg("--version")
            .env_clear()
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    ensure!(version.status.success(), "compiler unavailable");
    let version = String::from_utf8(version.stdout)?
        .lines()
        .last()
        .context("compiler version")?
        .to_owned();
    let state = Service {
        pool,
        compiler,
        version,
        token,
        slots: Arc::new(Semaphore::new(1)),
    };
    Ok(Router::new()
        .route("/health/live", get(|| async { "ok" }))
        .route("/api/v1/verify", post(verify))
        .route("/api/v1/record-match", post(record_match))
        .route("/api/v1/versions", get(versions))
        .route("/api/v1/contracts/{address}", get(lookup))
        .layer(DefaultBodyLimit::max(512 * 1024))
        .with_state(state))
}

type Error = (StatusCode, &'static str);
const DB: Error = (StatusCode::SERVICE_UNAVAILABLE, "database unavailable");
const INVALID: Error = (
    StatusCode::UNPROCESSABLE_ENTITY,
    "invalid or unsupported compiler output",
);
async fn lookup(State(s): State<Service>, Path(a): Path<Address>) -> Result<Json<Value>, Error> {
    let row:Option<Value>=sqlx::query_scalar("SELECT jsonb_build_object('compiler',compiler,'settings',settings,'abi',abi,'verified_at',verified_at,'code_hash','0x'||encode(code_hash,'hex'),'height',height) FROM current_verifications WHERE address=$1")
 .bind(a.as_slice()).fetch_optional(&s.pool).await.map_err(|_|DB)?;
    row.map(Json).ok_or((StatusCode::NOT_FOUND, "not verified"))
}

async fn versions(State(s): State<Service>, headers: HeaderMap) -> Result<Json<Value>, Error> {
    if headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        != Some(s.token.as_str())
    {
        return Err((StatusCode::UNAUTHORIZED, "authorization required"));
    }
    let output = timeout(
        Duration::from_secs(20),
        Command::new(&s.compiler)
            .arg("--list")
            .env_clear()
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| (StatusCode::GATEWAY_TIMEOUT, "compiler list timeout"))?
    .map_err(|_| (StatusCode::BAD_GATEWAY, "compiler list unavailable"))?;
    if !output.status.success() {
        return Err((StatusCode::BAD_GATEWAY, "compiler list unavailable"));
    }
    let versions: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| (StatusCode::BAD_GATEWAY, "compiler list unavailable"))?;
    Ok(Json(json!({"solidity": versions, "default": s.version})))
}

async fn compile(path: &str, version: Option<&str>, input: Vec<u8>) -> anyhow::Result<Value> {
    let mut command = Command::new(path);
    if let Some(version) = version.filter(|v| !v.is_empty()) {
        command.args(["--compiler", version]);
    }
    let mut child = command
        .args(["--standard-json", "--no-import-callback"])
        .env_clear()
        .current_dir("/")
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().context("stdin")?;
    let stdout = child.stdout.take().context("stdout")?;
    let mut output = Vec::new();
    const LIMIT: u64 = 4 * 1024 * 1024;
    tokio::try_join!(async move { stdin.write_all(&input).await }, async {
        stdout.take(LIMIT + 1).read_to_end(&mut output).await
    })?;
    ensure!(output.len() <= LIMIT as usize, "compiler output too large");
    ensure!(child.wait().await?.success(), "compiler failed");
    Ok(serde_json::from_slice(&output)?)
}

async fn verify(
    State(s): State<Service>,
    headers: HeaderMap,
    Json(req): Json<Submission>,
) -> Result<Json<Value>, Error> {
    if headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        != Some(s.token.as_str())
    {
        return Err((StatusCode::UNAUTHORIZED, "authorization required"));
    }
    let _permit = s
        .slots
        .try_acquire()
        .map_err(|_| (StatusCode::TOO_MANY_REQUESTS, "compiler busy"))?;
    if !req.sources.contains_key(&req.file) || req.sources.len() > 64 || req.contract.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "invalid source selection"));
    }
    let code: Option<(Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT block_hash,runtime_code FROM current_contract_codes WHERE address=$1",
    )
    .bind(req.address.as_slice())
    .fetch_optional(&s.pool)
    .await
    .map_err(|_| DB)?;
    let (block, runtime) = code.ok_or((StatusCode::NOT_FOUND, "no canonical code snapshot"))?;
    let language = req.language.as_deref().unwrap_or("solidity");
    if language.eq_ignore_ascii_case("vyper") {
        return verify_vyper(&s, req, block, runtime).await;
    }
    if !language.eq_ignore_ascii_case("solidity") {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, "unsupported language"));
    }
    let sources: Value = req
        .sources
        .into_iter()
        .map(|(k, v)| (k, json!({"content":v})))
        .collect();
    let mut settings = json!({"optimizer":{"enabled":req.optimizer_runs.is_some(),"runs":req.optimizer_runs.unwrap_or(200)},
 "outputSelection":{"*":{"*":["abi","evm.deployedBytecode.object","evm.deployedBytecode.immutableReferences"]}}});
    if let Some(evm) = req
        .evm_version
        .as_deref()
        .filter(|v| !v.is_empty() && *v != "default")
    {
        settings["evmVersion"] = json!(evm);
    }
    let input = json!({"language":"Solidity","sources":sources,"settings":settings});
    let selected = req
        .compiler_version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let output = timeout(
        Duration::from_secs(45),
        compile(&s.compiler, selected, input.to_string().into_bytes()),
    )
    .await
    .map_err(|_| (StatusCode::GATEWAY_TIMEOUT, "compiler timeout"))?
    .map_err(|_| INVALID)?;
    if output["errors"]
        .as_array()
        .is_some_and(|errors| errors.iter().any(|e| e["severity"] == "error"))
    {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "Solidity compilation failed",
        ));
    }
    let artifact = &output["contracts"][&req.file][&req.contract];
    let deployed = &artifact["evm"]["deployedBytecode"];
    if deployed["immutableReferences"]
        .as_object()
        .is_some_and(|v| !v.is_empty())
        || !artifact["abi"].is_array()
    {
        return Err(INVALID);
    }
    let bytes = hex::decode(deployed["object"].as_str().ok_or(INVALID)?).map_err(|_| INVALID)?;
    if bytes.is_empty() || bytes != runtime {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "runtime bytecode mismatch",
        ));
    }
    let hash = keccak256(&bytes);
    let saved=sqlx::query("INSERT INTO contract_verifications(address,code_hash,compiler,language,settings,sources,abi,provider)
 SELECT address,code_hash,$4,'solidity',$5,$6,$7,'solc-exact' FROM current_contract_codes
 WHERE address=$1 AND block_hash=$2 AND code_hash=$3 ON CONFLICT DO NOTHING")
 .bind(req.address.as_slice()).bind(block).bind(hash.as_slice()).bind(selected.unwrap_or(s.version.as_str()))
 .bind(json!({"file":req.file,"contract":req.contract,"settings":settings})).bind(sources).bind(&artifact["abi"])
 .execute(&s.pool).await.map_err(|_|DB)?;
    let current: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM current_verifications WHERE address=$1 AND code_hash=$2)",
    )
    .bind(req.address.as_slice())
    .bind(hash.as_slice())
    .fetch_one(&s.pool)
    .await
    .map_err(|_| DB)?;
    if !current {
        return Err((StatusCode::CONFLICT, "canonical code changed"));
    }
    Ok(Json(
        json!({"match":"exact_runtime","code_hash":hash,"inserted":saved.rows_affected()==1}),
    ))
}

async fn verify_vyper(
    s: &Service,
    req: Submission,
    block: Vec<u8>,
    runtime: Vec<u8>,
) -> Result<Json<Value>, Error> {
    let source = req
        .sources
        .get(&req.file)
        .cloned()
        .ok_or((StatusCode::BAD_REQUEST, "invalid source selection"))?;
    let compiler = std::env::var("VYPER_PATH").unwrap_or_else(|_| "vyper".into());
    let mut child = Command::new(&compiler)
        .args(["-f", "bytecode_runtime", "-"])
        .env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| (StatusCode::BAD_GATEWAY, "vyper unavailable"))?;
    let mut stdin = child.stdin.take().ok_or(INVALID)?;
    stdin
        .write_all(source.as_bytes())
        .await
        .map_err(|_| INVALID)?;
    drop(stdin);
    let output = timeout(Duration::from_secs(45), child.wait_with_output())
        .await
        .map_err(|_| (StatusCode::GATEWAY_TIMEOUT, "compiler timeout"))?
        .map_err(|_| INVALID)?;
    if !output.status.success() {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, "Vyper compilation failed"));
    }
    let text = String::from_utf8(output.stdout).map_err(|_| INVALID)?;
    let bytes = hex::decode(text.trim().trim_start_matches("0x")).map_err(|_| INVALID)?;
    if bytes.is_empty() || bytes != runtime {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "runtime bytecode mismatch",
        ));
    }
    let hash = keccak256(&bytes);
    let sources: Value = req
        .sources
        .into_iter()
        .map(|(k, v)| (k, json!({"content": v})))
        .collect();
    sqlx::query("INSERT INTO contract_verifications(address,code_hash,compiler,language,settings,sources,abi,provider)
 SELECT address,code_hash,$4,'vyper',$5,$6,'[]'::jsonb,'vyper-exact' FROM current_contract_codes
 WHERE address=$1 AND block_hash=$2 AND code_hash=$3 ON CONFLICT DO NOTHING")
        .bind(req.address.as_slice())
        .bind(block)
        .bind(hash.as_slice())
        .bind(req.compiler_version.as_deref().unwrap_or("vyper"))
        .bind(json!({"file": req.file, "contract": req.contract}))
        .bind(sources)
        .execute(&s.pool)
        .await
        .map_err(|_| DB)?;
    Ok(Json(json!({"match":"exact_runtime","code_hash":hash})))
}

async fn record_match(
    State(s): State<Service>,
    headers: HeaderMap,
    Json(req): Json<RecordMatch>,
) -> Result<Json<Value>, Error> {
    if headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        != Some(s.token.as_str())
    {
        return Err((StatusCode::UNAUTHORIZED, "authorization required"));
    }
    let bytes = hex::decode(req.deployed_bytecode.trim_start_matches("0x")).map_err(|_| INVALID)?;
    let runtime: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT runtime_code FROM current_contract_codes WHERE address=$1")
            .bind(req.address.as_slice())
            .fetch_optional(&s.pool)
            .await
            .map_err(|_| DB)?;
    let runtime = runtime.ok_or((StatusCode::NOT_FOUND, "no canonical code snapshot"))?;
    if bytes.is_empty() || bytes != runtime {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "runtime bytecode mismatch",
        ));
    }
    let hash = keccak256(&bytes);
    let sources: Value = req
        .sources
        .into_iter()
        .map(|(k, v)| (k, json!({"content": v})))
        .collect();
    sqlx::query("INSERT INTO contract_verifications(address,code_hash,compiler,language,settings,sources,abi,provider)
 SELECT address,code_hash,$3,$4,$5,$6,$7,$8 FROM current_contract_codes
 WHERE address=$1 AND code_hash=$2 ON CONFLICT DO NOTHING")
        .bind(req.address.as_slice())
        .bind(hash.as_slice())
        .bind(&req.compiler)
        .bind(&req.language)
        .bind(&req.settings)
        .bind(sources)
        .bind(&req.abi)
        .bind(&req.provider)
        .execute(&s.pool)
        .await
        .map_err(|_| DB)?;
    Ok(Json(json!({"match":"exact_runtime","code_hash":hash})))
}
