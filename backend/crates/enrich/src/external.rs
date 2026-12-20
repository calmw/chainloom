use anyhow::{Result, ensure};
use reqwest::{Client, Url};
use serde_json::Value;
use sqlx::PgPool;
use std::time::Duration;

fn endpoint(name: &str) -> Result<Option<Url>> {
    let Ok(raw) = std::env::var(name) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    let url = Url::parse(&raw)?;
    ensure!(
        url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(
                    url.host_str(),
                    Some("127.0.0.1" | "localhost" | "host.docker.internal")
                )),
        "invalid external endpoint"
    );
    Ok(Some(url))
}
fn ipfs(root: &Url, uri: &str) -> Option<Url> {
    let path = uri.strip_prefix("ipfs://")?;
    if path.len() > 1024
        || path.split('/').any(|x| {
            x.is_empty()
                || x == "."
                || x == ".."
                || !x
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
    {
        return None;
    }
    let mut url = root.clone();
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .push("ipfs")
        .extend(path.split('/'));
    Some(url)
}
async fn download(client: &Client, url: Url, limit: usize) -> Result<Vec<u8>> {
    let mut res = client.get(url).send().await?;
    ensure!(res.status().as_u16() == 200, "upstream error");
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        ensure!(bytes.len() + chunk.len() <= limit, "response too large");
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
pub struct Sources {
    client: Client,
    gateway: Option<Url>,
    beacon: Option<Url>,
}
pub type Image = (&'static str, Vec<u8>);
impl Sources {
    pub fn new() -> Result<Self> {
        Ok(Self {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(4))
                .build()?,
            gateway: endpoint("IPFS_GATEWAY")?,
            beacon: endpoint("BEACON_RPC_URL")?,
        })
    }
    pub async fn document(&self, uri: &str, doc: &mut Option<Value>) -> Result<Option<Image>> {
        let Some(root) = &self.gateway else {
            return Ok(None);
        };
        if doc.is_none()
            && let Some(url) = ipfs(root, uri)
        {
            let data: Value = serde_json::from_slice(&download(&self.client, url, 262144).await?)?;
            ensure!(
                data.is_object() && !data.to_string().contains(r"\u0000"),
                "invalid metadata"
            );
            *doc = Some(data)
        }
        let Some(url) = doc
            .as_ref()
            .and_then(|v| v["image"].as_str())
            .and_then(|s| ipfs(root, s))
        else {
            return Ok(None);
        };
        let Ok(bytes) = download(&self.client, url, 1048576).await else {
            return Ok(None);
        };
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(&[255, 216, 255]) {
            "image/jpeg"
        } else {
            return Ok(None);
        };
        Ok(Some((mime, bytes)))
    }
    pub async fn beacon_status(&self, pool: &PgPool) -> Result<()> {
        let Some(url) = &self.beacon else {
            return Ok(());
        };
        let pending = download(
            &self.client,
            url.join("eth/v1/beacon/pool/pending_deposits")?,
            4_194_304,
        )
        .await?;
        let body: Value = serde_json::from_slice(&pending)?;
        let rows = body["data"].as_array().cloned().unwrap_or_default();
        sqlx::query("DELETE FROM beacon_deposit_status WHERE status='pending'")
            .execute(pool)
            .await?;
        for row in &rows {
            let pubkey = hex_bytes(row["pubkey"].as_str().unwrap_or(""));
            let credentials = hex_bytes(row["withdrawal_credentials"].as_str().unwrap_or(""));
            let signature = hex_bytes(row["signature"].as_str().unwrap_or(""));
            let amount = row["amount"].as_str().and_then(|v| v.parse::<i64>().ok());
            if pubkey.is_empty()
                || credentials.is_empty()
                || signature.is_empty()
                || amount.is_none()
            {
                continue;
            }
            sqlx::query("INSERT INTO beacon_deposit_status(pubkey,withdrawal_credentials,amount,signature,status) VALUES($1,$2,$3,$4,'pending') ON CONFLICT(pubkey,withdrawal_credentials,signature) DO UPDATE SET status='pending',amount=excluded.amount,updated_at=now()")
                .bind(pubkey)
                .bind(credentials)
                .bind(amount.unwrap())
                .bind(signature)
                .execute(pool)
                .await?;
        }
        let logs: Vec<(Vec<u8>,)> =
            sqlx::query_as("SELECT data FROM beacon_deposit_logs ORDER BY height DESC LIMIT 1000")
                .fetch_all(pool)
                .await?;
        for (data,) in logs {
            let Some((pubkey, credentials, amount, signature)) = deposit_parts(&data) else {
                continue;
            };
            let pending = rows.iter().any(|row| {
                hex_bytes(row["pubkey"].as_str().unwrap_or("")) == pubkey
                    && hex_bytes(row["withdrawal_credentials"].as_str().unwrap_or(""))
                        == credentials
                    && hex_bytes(row["signature"].as_str().unwrap_or("")) == signature
            });
            if pending {
                continue;
            }
            sqlx::query("INSERT INTO beacon_deposit_status(pubkey,withdrawal_credentials,amount,signature,status) VALUES($1,$2,$3,$4,'completed') ON CONFLICT(pubkey,withdrawal_credentials,signature) DO UPDATE SET status=CASE WHEN beacon_deposit_status.status='invalid' THEN beacon_deposit_status.status ELSE 'completed' END,updated_at=now()")
                .bind(pubkey)
                .bind(credentials)
                .bind(amount)
                .bind(signature)
                .execute(pool)
                .await?;
        }
        Ok(())
    }
    pub async fn blobs(&self, pool: &PgPool, rpc: &str) -> Result<()> {
        let rows: Vec<(Vec<u8>, Vec<u8>)> = sqlx::query_as(
            "SELECT b.hash, decode(substr(blob,3),'hex') FROM blocks b JOIN canonical_transactions i ON i.block_hash=b.hash JOIN transactions t USING(tx_hash), jsonb_array_elements_text(coalesce(t.extra->'blobVersionedHashes','[]'::jsonb)) blobs(blob) WHERE b.canonical AND NOT EXISTS (SELECT FROM blob_bodies x WHERE x.hash=decode(substr(blob,3),'hex') AND x.blob_data IS NOT NULL) ORDER BY b.height DESC LIMIT 20",
        )
        .fetch_all(pool)
        .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let client = &self.client;
        for (block, hash) in rows {
            let body = jsonrpc(
                client,
                rpc,
                "eth_getBlobSidecars",
                serde_json::json!([format!("0x{}", hex_encode(&block))]),
            )
            .await?;
            let Some(sidecars) = body["result"].as_array() else {
                continue;
            };
            let wanted = format!("0x{}", hex_encode(&hash));
            for sidecar in sidecars {
                let commitment = sidecar
                    .get("kzgCommitment")
                    .or_else(|| sidecar.get("kzg_commitment"))
                    .and_then(|v| v.as_str());
                let sidecar_hash = sidecar
                    .get("blobHash")
                    .or_else(|| sidecar.get("hash"))
                    .and_then(|v| v.as_str());
                if sidecar_hash.is_some_and(|v| v.eq_ignore_ascii_case(&wanted))
                    || commitment.is_some_and(|v| versioned(v).eq_ignore_ascii_case(&wanted))
                {
                    sqlx::query("INSERT INTO blob_bodies(hash,blob_data,kzg_commitment,kzg_proof) VALUES($1,$2,$3,$4) ON CONFLICT(hash) DO UPDATE SET blob_data=excluded.blob_data,kzg_commitment=excluded.kzg_commitment,kzg_proof=excluded.kzg_proof,fetched_at=now()")
                        .bind(&hash)
                        .bind(sidecar.get("blob").and_then(|v| v.as_str()))
                        .bind(commitment)
                        .bind(sidecar.get("kzgProof").or_else(|| sidecar.get("kzg_proof")).and_then(|v| v.as_str()))
                        .execute(pool)
                        .await?;
                }
            }
        }
        let _ = self.beacon;
        Ok(())
    }
    pub async fn rewards(&self, pool: &PgPool) -> Result<()> {
        let static_reward: f64 = std::env::var("BLOCK_STATIC_REWARD")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.0);
        let tips = std::env::var("STATE_CHANGES_MINER_TIPS").as_deref() != Ok("false");
        let burnt = std::env::var("BLOCK_MINER_GETS_BURNT_FEES").as_deref() == Ok("true");
        sqlx::query("UPDATE chain_reward_config SET static_reward=$1, miner_gets_fees=$2, miner_gets_burnt_fees=$3")
            .bind(static_reward)
            .bind(tips)
            .bind(burnt)
            .execute(pool)
            .await?;
        Ok(())
    }
}

type DepositParts = (Vec<u8>, Vec<u8>, i64, Vec<u8>);

fn deposit_parts(data: &[u8]) -> Option<DepositParts> {
    let field = |slot: usize| -> Option<Vec<u8>> {
        let start = slot * 32;
        let offset = usize::try_from(u64::from_be_bytes(
            data.get(start + 24..start + 32)?.try_into().ok()?,
        ))
        .ok()?;
        let len = usize::try_from(u64::from_be_bytes(
            data.get(offset + 24..offset + 32)?.try_into().ok()?,
        ))
        .ok()?;
        data.get(offset + 32..offset + 32 + len).map(|b| b.to_vec())
    };
    let pubkey = field(0)?;
    let credentials = field(1)?;
    let amount = field(2)?;
    let signature = field(3)?;
    let mut raw = [0u8; 8];
    let n = amount.len().min(8);
    raw[..n].copy_from_slice(&amount[..n]);
    Some((pubkey, credentials, i64::from_le_bytes(raw), signature))
}
fn hex_bytes(value: &str) -> Vec<u8> {
    chainloom_chain::hex::decode(value.trim_start_matches("0x")).unwrap_or_default()
}
fn hex_encode(value: &[u8]) -> String {
    chainloom_chain::hex::encode(value)
}
fn versioned(commitment: &str) -> String {
    let Ok(bytes) = chainloom_chain::hex::decode(commitment.trim_start_matches("0x")) else {
        return String::new();
    };
    let hash = chainloom_chain::keccak256(bytes);
    let mut out = hash.as_slice().to_vec();
    if !out.is_empty() {
        out[0] = 0x01;
    }
    format!("0x{}", hex_encode(&out))
}
async fn jsonrpc(client: &Client, url: &str, method: &str, params: Value) -> Result<Value> {
    let body = client
        .post(url)
        .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
        .send()
        .await?
        .bytes()
        .await?;
    ensure!(body.len() <= 8_388_608, "rpc response too large");
    Ok(serde_json::from_slice(&body)?)
}
#[test]
fn gateway_paths() {
    let root = Url::parse("https://gateway.invalid/").unwrap();
    assert_eq!(
        ipfs(&root, "ipfs://cid/1.json").unwrap().as_str(),
        "https://gateway.invalid/ipfs/cid/1.json"
    );
    for uri in [
        "http://localhost",
        "ipfs://a/../x",
        "ipfs:////x",
        "ipfs://a/%2e",
        "ipfs://a?x",
    ] {
        assert!(ipfs(&root, uri).is_none())
    }
}
