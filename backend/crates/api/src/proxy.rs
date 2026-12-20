//! Detect proxy contracts from runtime bytecode and standard storage slots.
use crate::v2;
use chainloom_chain::hex;
use serde_json::{Value as V, json};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const SLOT_1967: &str = "0x360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc";
const SLOT_BEACON: &str = "0xa3f0ad74e5423aebfd80d3ef4346578335a9a72aeaee59ff6cb3582b35133d50";
const SLOT_OZ: &str = "0x7050c9e0f4ca769c69bd3a8ef740bc37934f8e2c036e5a723fd8ee048ed3f8c3";
const SLOT_1822: &str = "0xc5f16f0fcc639fa48a6947836d9850f504798523bf8c9a3a87d5876cf622bcf7";
const SAFE_PREFIXES: &[&str] = &[
    "608060405273ffffffffffffffffffffffffffffffffffffffff60005416",
    "608060405260005463a619486e",
];

#[derive(Clone)]
struct Detected {
    proxy_type: &'static str,
    implementations: Vec<Vec<u8>>,
    code: Vec<u8>,
}

pub async fn enrich_address(pool: &PgPool, address: &mut V) {
    let Some(hash) = address["hash"].as_str() else {
        return;
    };
    let Ok(bytes) = v2::bytes(hash, 20) else {
        return;
    };
    if let Some(found) = detect(pool, &bytes).await {
        if !found.code.is_empty() {
            address["is_contract"] = json!(true);
        }
        if let Some(kind) = found.proxy_type_json() {
            address["proxy_type"] = kind;
            address["implementations"] = implementations_json(pool, &found.implementations).await;
        }
    }
}

pub async fn enrich_contract(pool: &PgPool, contract: &mut V) {
    let Some(hash) = contract["address_hash"].as_str() else {
        return;
    };
    let Ok(bytes) = v2::bytes(hash, 20) else {
        return;
    };
    if let Some(found) = detect(pool, &bytes).await
        && let Some(kind) = found.proxy_type_json()
    {
        contract["proxy_type"] = kind;
        contract["implementations"] = implementations_json(pool, &found.implementations).await;
    }
}

pub async fn enrich_transaction(pool: &PgPool, tx: &mut V) {
    for key in ["from", "to", "created_contract"] {
        if tx.get(key).is_some_and(V::is_object) {
            enrich_address(pool, &mut tx[key]).await;
        }
    }
}

impl Detected {
    fn proxy_type_json(&self) -> Option<V> {
        (!self.implementations.is_empty()).then(|| json!(self.proxy_type))
    }
}

async fn implementations_json(pool: &PgPool, hashes: &[Vec<u8>]) -> V {
    let mut items = Vec::new();
    for hash in hashes {
        let name: Option<String> = sqlx::query_scalar(
            "SELECT settings->>'contract' FROM current_verifications WHERE address=$1",
        )
        .bind(hash)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        items.push(json!({
            "address_hash": format!("0x{}", hex::encode(hash)),
            "name": name,
        }));
    }
    V::Array(items)
}

async fn detect(pool: &PgPool, address: &[u8]) -> Option<Detected> {
    let key = hex::encode(address);
    if let Some(cached) = cache_get(&key) {
        return cached;
    }
    let code = load_code(pool, address).await.unwrap_or_default();
    let found = if code.is_empty() {
        Detected {
            proxy_type: "",
            implementations: Vec::new(),
            code,
        }
    } else if let Some((kind, implementations)) = from_bytecode(&code) {
        Detected {
            proxy_type: kind,
            implementations,
            code,
        }
    } else if let Some(found) = from_chain(address, &code).await {
        Detected {
            proxy_type: found.0,
            implementations: found.1,
            code,
        }
    } else {
        Detected {
            proxy_type: "",
            implementations: Vec::new(),
            code,
        }
    };
    cache_put(key, Some(found.clone()));
    Some(found)
}

fn from_bytecode(code: &[u8]) -> Option<(&'static str, Vec<Vec<u8>>)> {
    if code.len() == 23 && code.starts_with(&[0xef, 0x01, 0x00]) {
        return Some(("eip7702", vec![code[3..23].to_vec()]));
    }
    if let Some(addr) = eip1167(code) {
        return Some(("eip1167", vec![addr]));
    }
    if let Some(addr) = clone_immutable(code) {
        return Some(("clone_with_immutable_arguments", vec![addr]));
    }
    if code.len() <= 100
        && let Some(pos) = find(
            code,
            &[
                0x3d, 0x3d, 0x3d, 0x3d, 0x36, 0x3d, 0x3d, 0x37, 0x36, 0x3d, 0x73,
            ],
        )
        && pos + 31 <= code.len()
    {
        return Some(("minimal_proxy", vec![code[pos + 11..pos + 31].to_vec()]));
    }
    None
}

fn eip1167(code: &[u8]) -> Option<Vec<u8>> {
    const A: &[u8] = &[0x36, 0x3d, 0x3d, 0x37, 0x3d, 0x3d, 0x3d, 0x36, 0x3d, 0x73];
    const A_TAIL: &[u8] = &[
        0x5a, 0xf4, 0x3d, 0x82, 0x80, 0x3e, 0x90, 0x3d, 0x91, 0x60, 0x2b, 0x57, 0xfd, 0x5b, 0xf3,
    ];
    const B: &[u8] = &[
        0x3d, 0x3d, 0x3d, 0x3d, 0x36, 0x3d, 0x3d, 0x37, 0x36, 0x3d, 0x73,
    ];
    const B_TAIL: &[u8] = &[
        0x5a, 0xf4, 0x3d, 0x3d, 0x93, 0x80, 0x3e, 0x60, 0x2a, 0x57, 0xfd, 0x5b, 0xf3,
    ];
    if code.len() == 45 && code.starts_with(A) && code[30..].starts_with(A_TAIL) {
        return Some(code[10..30].to_vec());
    }
    if code.len() == 44 && code.starts_with(B) && code[31..].starts_with(B_TAIL) {
        return Some(code[11..31].to_vec());
    }
    None
}

fn clone_immutable(code: &[u8]) -> Option<Vec<u8>> {
    const SOLADY: &[u8] = &[0x36, 0x3d, 0x3d, 0x37, 0x3d, 0x3d, 0x3d, 0x36, 0x3d, 0x73];
    const SOLADY_TAIL: &[u8] = &[
        0x5a, 0xf4, 0x3d, 0x3d, 0x93, 0x80, 0x3e, 0x60, 0x2a, 0x57, 0xfd, 0x5b, 0xf3,
    ];
    if code.len() >= 45 && code.starts_with(SOLADY) && code[30..45] == *SOLADY_TAIL {
        return Some(code[10..30].to_vec());
    }
    None
}

async fn from_chain(address: &[u8], code: &[u8]) -> Option<(&'static str, Vec<Vec<u8>>)> {
    let hash = format!("0x{}", hex::encode(address));
    let hex_code = hex::encode(code);
    if SAFE_PREFIXES
        .iter()
        .any(|prefix| hex_code.starts_with(prefix))
        && let Some(master) = storage_address(&hash, "0x0").await
    {
        return Some(("master_copy", vec![master]));
    }
    if let Some(implementation) = storage_address(&hash, SLOT_1967).await {
        return Some(("eip1967", vec![implementation]));
    }
    if let Some(beacon) = storage_address(&hash, SLOT_BEACON).await {
        let beacon_hash = format!("0x{}", hex::encode(&beacon));
        if let Some(implementation) = call_address(&beacon_hash, "0x5c60da1b").await {
            return Some(("eip1967_beacon", vec![implementation]));
        }
        return Some(("eip1967_beacon", vec![beacon]));
    }
    if let Some(implementation) = storage_address(&hash, SLOT_OZ).await {
        return Some(("eip1967_oz", vec![implementation]));
    }
    if let Some(implementation) = storage_address(&hash, SLOT_1822).await {
        return Some(("eip1822", vec![implementation]));
    }
    for (selector, kind) in [
        ([0x5c, 0x60, 0xda, 0x1b], "basic_implementation"),
        ([0xaa, 0xf1, 0x0f, 0x42], "basic_get_implementation"),
        ([0xbb, 0x82, 0xaa, 0x5e], "comptroller"),
    ] {
        if find(code, &selector).is_some()
            && let Some(implementation) =
                call_address(&hash, &format!("0x{}", hex::encode(selector))).await
        {
            return Some((kind, vec![implementation]));
        }
    }
    if find(code, &[0x52, 0xef, 0x6b, 0x2c]).is_some()
        && let Some(facets) = call_addresses(&hash, "0x52ef6b2c").await
        && !facets.is_empty()
    {
        return Some(("eip2535", facets));
    }
    None
}

async fn load_code(pool: &PgPool, address: &[u8]) -> Option<Vec<u8>> {
    if let Ok(Some(code)) = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT runtime_code FROM current_contract_codes WHERE address=$1",
    )
    .bind(address)
    .fetch_optional(pool)
    .await
        && !code.is_empty()
    {
        return Some(code);
    }
    let hash = format!("0x{}", hex::encode(address));
    let result = rpc("eth_getCode", json!([hash, "latest"])).await.ok()?;
    hex::decode(result.trim_start_matches("0x")).ok()
}

async fn storage_address(address: &str, slot: &str) -> Option<Vec<u8>> {
    let value = rpc("eth_getStorageAt", json!([address, slot, "latest"]))
        .await
        .ok()?;
    word_address(&value)
}

async fn call_address(address: &str, data: &str) -> Option<Vec<u8>> {
    let value = rpc("eth_call", json!([{"to": address, "data": data}, "latest"]))
        .await
        .ok()?;
    word_address(&value)
}

async fn call_addresses(address: &str, data: &str) -> Option<Vec<Vec<u8>>> {
    let value = rpc("eth_call", json!([{"to": address, "data": data}, "latest"]))
        .await
        .ok()?;
    let bytes = hex::decode(value.trim_start_matches("0x")).ok()?;
    if bytes.len() < 64 {
        return None;
    }
    let offset = usize::try_from(u64_word(&bytes, 0)?).ok()?;
    let len = usize::try_from(u64_word(&bytes, offset)?).ok()?;
    let mut out = Vec::new();
    for i in 0..len.min(100) {
        let start = offset + 32 + i * 32;
        let addr = bytes.get(start + 12..start + 32)?.to_vec();
        if addr.iter().any(|b| *b != 0) && !out.contains(&addr) {
            out.push(addr);
        }
    }
    Some(out)
}

pub(crate) async fn rpc_balance(address: &str, block: i64) -> Option<String> {
    let tag = format!("0x{block:x}");
    let value = rpc("eth_getBalance", json!([address, tag])).await.ok()?;
    hex_quantity(&value)
}

pub(crate) async fn rpc_token_balance(
    contract: &str,
    holder: &str,
    token_id: Option<&str>,
    block: i64,
) -> Option<String> {
    let holder = holder.trim_start_matches("0x");
    let data = if let Some(id) = token_id.filter(|v| !v.is_empty() && *v != "null") {
        let id = id.parse::<u128>().ok()?;
        format!("0x00fdd58e{:0>64}{id:064x}", holder)
    } else {
        format!("0x70a08231{:0>64}", holder)
    };
    let tag = format!("0x{block:x}");
    let value = rpc("eth_call", json!([{"to": contract, "data": data}, tag]))
        .await
        .ok()?;
    hex_quantity(&value)
}

pub(crate) async fn rpc(method: &str, params: V) -> Result<String, ()> {
    let url = std::env::var("READ_RPC_URL").map_err(|_| ())?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
        .map_err(|_| ())?;
    let body: V = client
        .post(url)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
        .send()
        .await
        .map_err(|_| ())?
        .json()
        .await
        .map_err(|_| ())?;
    body["result"].as_str().map(str::to_owned).ok_or(())
}

fn word_address(value: &str) -> Option<Vec<u8>> {
    let bytes = hex::decode(value.trim_start_matches("0x")).ok()?;
    if bytes.len() < 20 {
        return None;
    }
    let addr = bytes[bytes.len() - 20..].to_vec();
    addr.iter().any(|b| *b != 0).then_some(addr)
}

fn hex_quantity(value: &str) -> Option<String> {
    let raw = value.trim_start_matches("0x");
    if raw.is_empty() {
        return Some("0".into());
    }
    u128::from_str_radix(raw, 16)
        .ok()
        .map(|n| n.to_string())
        .or_else(|| {
            let bytes = hex::decode(if raw.len() % 2 == 1 {
                format!("0{raw}")
            } else {
                raw.to_owned()
            })
            .ok()?;
            Some(
                bytes
                    .iter()
                    .fold(0u128, |acc, b| {
                        acc.saturating_mul(256).saturating_add(*b as u128)
                    })
                    .to_string(),
            )
        })
}

fn u64_word(bytes: &[u8], offset: usize) -> Option<u64> {
    let word = bytes.get(offset..offset + 32)?;
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&word[24..]);
    Some(u64::from_be_bytes(raw))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

type DetectionCache = Mutex<HashMap<String, (Instant, Option<Detected>)>>;

fn cache() -> &'static DetectionCache {
    static CACHE: OnceLock<DetectionCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_get(key: &str) -> Option<Option<Detected>> {
    let guard = cache().lock().ok()?;
    let (at, value) = guard.get(key)?;
    (at.elapsed() < Duration::from_secs(60)).then(|| value.clone())
}

fn cache_put(key: String, value: Option<Detected>) {
    if let Ok(mut guard) = cache().lock() {
        if guard.len() > 2048 {
            guard.clear();
        }
        guard.insert(key, (Instant::now(), value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_eip1167() {
        let mut code = vec![0x36, 0x3d, 0x3d, 0x37, 0x3d, 0x3d, 0x3d, 0x36, 0x3d, 0x73];
        code.extend([0x11; 20]);
        code.extend([
            0x5a, 0xf4, 0x3d, 0x82, 0x80, 0x3e, 0x90, 0x3d, 0x91, 0x60, 0x2b, 0x57, 0xfd, 0x5b,
            0xf3,
        ]);
        let (kind, implementations) = from_bytecode(&code).unwrap();
        assert_eq!(kind, "eip1167");
        assert_eq!(implementations[0], vec![0x11; 20]);
    }

    #[test]
    fn detects_eip7702() {
        let mut code = vec![0xef, 0x01, 0x00];
        code.extend([0x22; 20]);
        let (kind, implementations) = from_bytecode(&code).unwrap();
        assert_eq!(kind, "eip7702");
        assert_eq!(implementations[0], vec![0x22; 20]);
    }
}
