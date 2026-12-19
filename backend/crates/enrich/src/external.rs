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
                && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))),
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
    market: Option<Url>,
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
            market: endpoint("MARKET_URL")?,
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
    pub async fn quote(&self, pool: &PgPool) -> Result<()> {
        let Some(url) = &self.market else {
            return Ok(());
        };
        let q: Value = serde_json::from_slice(&download(&self.client, url.clone(), 16384).await?)?;
        let timestamp = q["timestamp"]
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("missing timestamp"))?;
        let price = q["price"]
            .as_f64()
            .filter(|n| *n > 0.)
            .ok_or_else(|| anyhow::anyhow!("bad price"))?;
        let cap = q["market_cap"].as_f64().filter(|n| *n >= 0.);
        sqlx::query("SELECT record_quote($1,$2,$3)")
            .bind(timestamp)
            .bind(price)
            .bind(cap)
            .execute(pool)
            .await?;
        Ok(())
    }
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
