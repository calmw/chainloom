//! Operational and canonical chain queries.
use axum::{Router, extract::State, http::StatusCode, routing::get};
use chainloom_query::Queries;
use tower_http::trace::TraceLayer;

mod aa;
mod account;
mod cache;
mod channels;
mod compat;
mod csv;
mod eth_rpc;
mod extra;
mod gaps;
mod graphql;
mod mail;
mod metrics;
mod proxy;
mod read;
mod resources;
mod revert;
mod services;
mod standard;
mod state_changes;
mod v2;
mod verify;
pub fn router(queries: Option<Queries>) -> Router {
    metrics::init();
    metrics::spawn_refresh(queries.clone());
    let bus = channels::start(queries.as_ref().map(|q| q.0.pool().clone()));
    Router::new()
        .merge(
            Router::new()
                .route("/socket/v2/websocket", get(channels::upgrade))
                .with_state(bus.clone()),
        )
        .route("/health/live", get(|| async { "ok" }))
        .route("/health/ready", get(ready))
        .route("/index-status", get(status))
        .route("/metrics", get(metrics::export))
        .route("/api/v1/transactions/{hash}/activity", get(activity))
        .route("/api/v1/addresses/{address}/balances", get(balances))
        .route("/api/v1/tokens/{contract}", get(token))
        .route("/api/v1/tokens/{contract}/instances/{id}", get(instance))
        .route("/api/v1/signatures/{selector}", get(signatures))
        .route(
            "/api/v1/contracts/{address}/read",
            axum::routing::post(read::call),
        )
        .route("/api/eth-rpc", axum::routing::post(eth_rpc::handle))
        .route("/api/v1/eth-rpc", axum::routing::post(eth_rpc::handle))
        .route(
            "/api/legacy/eth/{method}",
            axum::routing::post(eth_rpc::legacy),
        )
        .route("/api/v1/supply", get(standard::supply_route))
        .route("/api/supply", get(standard::supply_route))
        .route("/api", get(compat::scan))
        .route("/api/gas-price-oracle", get(gaps::gas_price_oracle))
        .route("/api/v1/gas-price-oracle", get(gaps::gas_price_oracle))
        .route("/api/v1/graphql", axum::routing::post(compat::graphql))
        .route("/graphql", axum::routing::post(compat::graphql))
        .route("/api/v1/graphql/websocket", get(graphql::upgrade))
        .route(
            "/api/v2/scam-badge-addresses",
            get(gaps::badges_get)
                .post(gaps::badges_post)
                .delete(gaps::badges_delete),
        )
        .route(
            "/api/v2/import/smart-contracts/{address}",
            get(gaps::import_search),
        )
        .route("/api/v1/search", get(extra::v1_search))
        .route("/api/v1/docs/swagger.yaml", get(services::swagger))
        .route("/downloadFile", get(services::download))
        .route("/api/v1/{*path}", get(services::get).post(services::post))
        .route("/api/account/v2/get_csrf", get(account::csrf))
        .route("/api/account/v2/siwe_message", get(account::siwe_message))
        .route(
            "/api/account/v2/authenticate_via_wallet",
            axum::routing::post(account::wallet),
        )
        .route(
            "/api/account/v2/send_otp",
            axum::routing::post(account::send_otp),
        )
        .route(
            "/api/account/v2/confirm_otp",
            axum::routing::post(account::confirm_otp),
        )
        .route(
            "/api/account/v2/email/link",
            axum::routing::post(account::link_email),
        )
        .route(
            "/api/account/v2/address/link",
            axum::routing::post(account::link_address),
        )
        .route(
            "/api/account/auth/logout",
            get(account::logout).post(account::logout),
        )
        .route(
            "/api/account/v2/user/{*resource}",
            get(account::handle)
                .put(account::handle)
                .delete(account::handle)
                .post(account::handle),
        )
        .route(
            "/api/account/v2/tags/address/{hash}",
            get(standard::address_tags),
        )
        .route(
            "/api/account/v2/tags/transaction/{hash}",
            get(standard::transaction_tags),
        )
        .route("/api/v2/key", axum::routing::post(standard::issue_key))
        .route("/api/v2/transactions/watchlist", get(account::handle))
        .route(
            "/api/v2/main-page/transactions/watchlist",
            get(account::handle),
        )
        .route(
            "/api/v2/smart-contracts/{address}/verification/via/{method}",
            axum::routing::post(verify::submit),
        )
        .route(
            "/api/v2/{*path}",
            get(v2::handler)
                .post(extra::write)
                .patch(extra::write)
                .delete(extra::write),
        )
        .layer(axum::middleware::from_fn(standard::limit))
        .layer(axum::middleware::from_fn_with_state(
            queries.clone(),
            epoch_headers,
        ))
        .layer(axum::Extension(bus))
        .layer(chainloom_http::cors_layer(&[
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::PUT,
            axum::http::Method::DELETE,
            axum::http::Method::PATCH,
        ]))
        .with_state(queries)
        .layer(axum::middleware::from_fn(metrics::track))
        .layer(TraceLayer::new_for_http())
}
async fn epoch_headers(
    State(queries): State<Option<Queries>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let mut response = next.run(request).await;
    if let Some(q) = queries
        && let Ok(Some((epoch, revision))) =
            sqlx::query_as::<_, (i64, i64)>("SELECT epoch,coverage_revision FROM chain_state")
                .fetch_optional(q.0.pool())
                .await
    {
        if let Ok(value) = epoch.to_string().parse() {
            response.headers_mut().insert("x-chain-epoch", value);
        }
        if let Ok(value) = revision.to_string().parse() {
            response.headers_mut().insert("x-coverage-revision", value);
        }
    }
    response
}
async fn ready(State(queries): State<Option<Queries>>) -> StatusCode {
    if let Some(q) = queries
        && q.ready().await
    {
        return StatusCode::OK;
    }
    StatusCode::SERVICE_UNAVAILABLE
}

async fn status(
    State(q): State<Option<Queries>>,
) -> Result<axum::Json<serde_json::Value>, StatusCode> {
    q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?
        .index_status()
        .await
        .map(axum::Json)
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)
}
use axum::{Json, extract::Path};
use chainloom_chain::{Address, B256, hex};
use chainloom_query::decode;
type Response = Result<Json<serde_json::Value>, StatusCode>;
async fn activity(State(q): State<Option<Queries>>, Path(hash): Path<String>) -> Response {
    let hash = hash.parse::<B256>().map_err(|_| StatusCode::BAD_REQUEST)?;
    let tx = q
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?
        .0
        .activity(hash.as_slice())
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(decode::activity(tx)))
}
async fn balances(State(q): State<Option<Queries>>, Path(address): Path<String>) -> Response {
    let a = address
        .parse::<Address>()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?
        .0
        .balances(a.as_slice())
        .await
        .map(Json)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
}
async fn token(State(q): State<Option<Queries>>, Path(contract): Path<String>) -> Response {
    let a = contract
        .parse::<Address>()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?
        .0
        .token(a.as_slice())
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}
async fn instance(
    State(q): State<Option<Queries>>,
    Path((contract, id)): Path<(String, String)>,
) -> Response {
    let a = contract
        .parse::<Address>()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let id = id
        .parse::<chainloom_chain::U256>()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?
        .0
        .instance(a.as_slice(), id.to_string())
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}
async fn signatures(State(q): State<Option<Queries>>, Path(selector): Path<String>) -> Response {
    let key = hex::decode(selector).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !matches!(key.len(), 4 | 32) {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(Json(
        lookup_signatures(q.as_ref().map(|q| q.0.pool()), &key).await,
    ))
}
async fn lookup_signatures(pool: Option<&sqlx::PgPool>, key: &[u8]) -> serde_json::Value {
    let mut extra = Vec::new();
    if let Some(pool) = pool
        && let Ok(rows) = sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT abi FROM current_verifications WHERE jsonb_typeof(abi)='array' LIMIT 500",
        )
        .fetch_all(pool)
        .await
    {
        for abi in rows {
            if let Ok(parsed) = serde_json::from_value(abi) {
                extra.push(parsed);
            }
        }
    }
    let mut body = decode::signatures_with(key, &extra);
    if body["candidates"].as_array().is_some_and(|v| v.is_empty())
        && let Some(found) = remote_signatures(key).await
    {
        body = found;
    }
    body
}
async fn remote_signatures(key: &[u8]) -> Option<serde_json::Value> {
    let base = std::env::var("SIGNATURE_PROVIDER_URL").ok()?;
    if base.trim().is_empty() {
        return None;
    }
    let hex = format!("0x{}", hex::encode(key));
    let path = if key.len() == 32 {
        "event-signatures"
    } else {
        "signatures"
    };
    let url = format!(
        "{}/api/v1/{path}/?hex_signature={hex}",
        base.trim_end_matches('/')
    );
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(4))
        .build()
        .ok()?;
    let body: serde_json::Value = client.get(url).send().await.ok()?.json().await.ok()?;
    let mut candidates: Vec<String> = body["results"]
        .as_array()?
        .iter()
        .filter_map(|item| item["text_signature"].as_str().map(str::to_owned))
        .collect();
    candidates.sort();
    candidates.dedup();
    if candidates.is_empty() {
        return None;
    }
    Some(serde_json::json!({"source":"provider","candidates":candidates}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;
    #[tokio::test]
    async fn no_database() {
        for (path, status) in [
            ("/health/live", 200),
            ("/health/ready", 503),
            ("/metrics", 200),
            ("/unknown", 404),
        ] {
            let req = axum::http::Request::get(path)
                .body(axum::body::Body::empty())
                .unwrap();
            assert_eq!(router(None).oneshot(req).await.unwrap().status(), status);
        }
        let app = router(None);
        let live = axum::http::Request::get("/health/live")
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(app.clone().oneshot(live).await.unwrap().status(), 200);
        let scrape = axum::http::Request::get("/metrics")
            .body(axum::body::Body::empty())
            .unwrap();
        let body = axum::body::to_bytes(app.oneshot(scrape).await.unwrap().into_body(), 64 * 1024)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("chainloom_http_requests_total"));
        assert!(text.contains("route=\"/health/live\""));
        assert!(!text.contains("route=\"/metrics\""));
        #[cfg(unix)]
        assert!(text.contains("chainloom_filesystem_size_bytes"));
        #[cfg(target_os = "linux")]
        assert!(text.contains("chainloom_process_resident_memory_bytes"));
    }
}
