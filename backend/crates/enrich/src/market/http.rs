use anyhow::{Result, ensure};
use reqwest::{Client, Url};
use serde_json::Value;
use std::time::Duration;

pub fn client() -> Result<Client> {
    Ok(Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?)
}

pub fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        || (url.scheme() == "http"
            && matches!(
                url.host_str(),
                Some("127.0.0.1" | "localhost" | "host.docker.internal")
            ))
}

pub fn parse_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw)?;
    ensure!(allowed(&url), "invalid external endpoint");
    Ok(url)
}

pub async fn get(
    client: &Client,
    url: Url,
    headers: &[(&str, String)],
    limit: usize,
) -> Result<Value> {
    ensure!(allowed(&url), "invalid external endpoint");
    let mut req = client.get(url).header("Accept", "application/json");
    for (name, value) in headers {
        req = req.header(*name, value);
    }
    read(req, limit).await
}

pub async fn post(
    client: &Client,
    url: Url,
    headers: &[(&str, String)],
    body: &Value,
    limit: usize,
) -> Result<Value> {
    ensure!(allowed(&url), "invalid external endpoint");
    let mut req = client
        .post(url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .json(body);
    for (name, value) in headers {
        req = req.header(*name, value);
    }
    read(req, limit).await
}

async fn read(req: reqwest::RequestBuilder, limit: usize) -> Result<Value> {
    let mut res = req.send().await?;
    ensure!(res.status().as_u16() == 200, "upstream error");
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        ensure!(bytes.len() + chunk.len() <= limit, "response too large");
        bytes.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub fn join(base: &str, path: &str) -> Result<Url> {
    let mut url = parse_url(base)?;
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("invalid external endpoint"))?;
        segments.pop_if_empty();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            segments.push(part);
        }
    }
    Ok(url)
}

pub fn with_query(mut url: Url, pairs: &[(&str, String)]) -> Url {
    {
        let mut query = url.query_pairs_mut();
        for (key, value) in pairs {
            query.append_pair(key, value);
        }
    }
    url
}
