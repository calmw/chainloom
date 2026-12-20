use super::parse::{env, positive};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct TwapConfig {
    pub pool: String,
    pub wrapped: String,
    pub quote: String,
    pub window: u32,
    pub quote_decimals: u8,
    pub native_decimals: u8,
}

impl TwapConfig {
    pub fn native() -> Result<Self> {
        Self::load("", "MARKET_UNISWAP_POOL")
    }
    pub fn secondary() -> Result<Self> {
        Self::load("SECONDARY_", "MARKET_UNISWAP_SECONDARY_POOL")
    }
    fn load(prefix: &str, pool_key: &str) -> Result<Self> {
        let pool = env(pool_key).ok_or_else(|| anyhow::anyhow!("Uniswap pool not specified"))?;
        let wrapped = env(&format!("MARKET_UNISWAP_{prefix}WRAPPED_NATIVE"))
            .or_else(|| env("MARKET_UNISWAP_WRAPPED_NATIVE"))
            .ok_or_else(|| anyhow::anyhow!("Uniswap wrapped native not specified"))?;
        let quote = env(&format!("MARKET_UNISWAP_{prefix}QUOTE_TOKEN"))
            .or_else(|| env("MARKET_UNISWAP_QUOTE_TOKEN"))
            .ok_or_else(|| anyhow::anyhow!("Uniswap quote token not specified"))?;
        ensure!(
            pool != wrapped && pool != quote && wrapped != quote,
            "invalid Uniswap pool config"
        );
        Ok(Self {
            pool,
            wrapped,
            quote,
            window: env("MARKET_UNISWAP_WINDOW")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1800),
            quote_decimals: env("MARKET_UNISWAP_QUOTE_DECIMALS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(6),
            native_decimals: env("MARKET_UNISWAP_NATIVE_DECIMALS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(18),
        })
    }
}

pub async fn quote(rpc: &str, cfg: &TwapConfig) -> Result<String> {
    let token0 = call_address(rpc, &cfg.pool, "0x0dfe1681").await?;
    let token1 = call_address(rpc, &cfg.pool, "0xd21220a7").await?;
    let wrapped = normalize(&cfg.wrapped)?;
    let quote = normalize(&cfg.quote)?;
    ensure!(
        (token0 == wrapped && token1 == quote) || (token0 == quote && token1 == wrapped),
        "Uniswap pool tokens mismatch"
    );
    let data = observe_calldata(cfg.window);
    let raw = eth_call(rpc, &cfg.pool, &data).await?;
    let (older, newer) = decode_observe(&raw)?;
    ensure!(cfg.window > 0, "invalid Uniswap window");
    let tick = average_tick(older, newer, cfg.window)?;
    let price = tick_price(
        tick,
        token0 == wrapped,
        cfg.native_decimals,
        cfg.quote_decimals,
    )?;
    positive(&json!(price)).ok_or_else(|| anyhow::anyhow!("bad Uniswap price"))
}

fn observe_calldata(window: u32) -> String {
    // observe(uint32[]) with [window, 0]
    let mut out = String::from("0x883bdbfd");
    out.push_str(&format!("{:064x}", 32));
    out.push_str(&format!("{:064x}", 2));
    out.push_str(&format!("{:064x}", window));
    out.push_str(&format!("{:064x}", 0));
    out
}

async fn call_address(rpc: &str, to: &str, selector: &str) -> Result<String> {
    let raw = eth_call(rpc, to, selector).await?;
    let bytes = decode_hex(&raw)?;
    ensure!(bytes.len() >= 32, "bad token address");
    Ok(format!("0x{}", hex::encode(&bytes[12..32])))
}

async fn eth_call(rpc: &str, to: &str, data: &str) -> Result<String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()?;
    let body = client
        .post(rpc)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"eth_call","params":[{"to":to,"data":data},"latest"]}))
        .send()
        .await?
        .bytes()
        .await?;
    ensure!(body.len() <= 1_048_576, "rpc response too large");
    let value: Value = serde_json::from_slice(&body)?;
    value["result"]
        .as_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| anyhow::anyhow!("Uniswap eth_call failed"))
}

fn decode_observe(raw: &str) -> Result<(i64, i64)> {
    let bytes = decode_hex(raw)?;
    ensure!(bytes.len() >= 128, "bad observe response");
    let off0 = word_usize(&bytes, 0)?;
    let older = array_i56(&bytes, off0)?;
    Ok((older[0], older[1]))
}

fn array_i56(bytes: &[u8], offset: usize) -> Result<Vec<i64>> {
    let len = word_usize(bytes, offset)?;
    ensure!(len >= 2, "bad observe array");
    let mut out = Vec::new();
    for i in 0..2 {
        out.push(word_i56(bytes, offset + 32 + i * 32)?);
    }
    Ok(out)
}

fn average_tick(older: i64, newer: i64, window: u32) -> Result<i32> {
    let delta = newer - older;
    let tick = delta / i64::from(window);
    i32::try_from(tick).map_err(|_| anyhow::anyhow!("bad Uniswap tick"))
}

fn tick_price(
    tick: i32,
    wrapped_is_token0: bool,
    native_decimals: u8,
    quote_decimals: u8,
) -> Result<f64> {
    let mut price = 1.0001f64.powi(tick);
    if wrapped_is_token0 {
        price *= 10f64.powi(i32::from(native_decimals) - i32::from(quote_decimals));
    } else {
        ensure!(price != 0., "bad Uniswap price");
        price = 10f64.powi(i32::from(quote_decimals) - i32::from(native_decimals)) / price;
    }
    ensure!(price.is_finite() && price > 0., "bad Uniswap price");
    Ok(price)
}

fn normalize(value: &str) -> Result<String> {
    let hex = value.trim().trim_start_matches("0x").to_ascii_lowercase();
    ensure!(
        hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "bad address"
    );
    Ok(format!("0x{hex}"))
}

fn decode_hex(value: &str) -> Result<Vec<u8>> {
    chainloom_chain::hex::decode(value.trim_start_matches("0x"))
        .map_err(|_| anyhow::anyhow!("bad hex"))
}

fn word_usize(bytes: &[u8], offset: usize) -> Result<usize> {
    let word = bytes
        .get(offset..offset + 32)
        .ok_or_else(|| anyhow::anyhow!("bad abi word"))?;
    Ok(usize::try_from(u64::from_be_bytes(
        word[24..32].try_into()?,
    ))?)
}

fn word_i56(bytes: &[u8], offset: usize) -> Result<i64> {
    let word = bytes
        .get(offset..offset + 32)
        .ok_or_else(|| anyhow::anyhow!("bad abi word"))?;
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&word[24..32]);
    Ok(i64::from_be_bytes(raw))
}

mod hex {
    pub fn encode(bytes: &[u8]) -> String {
        chainloom_chain::hex::encode(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_and_selector() {
        assert!(observe_calldata(1800).starts_with("0x883bdbfd"));
        let price = tick_price(0, true, 18, 18).unwrap();
        assert!((price - 1.0).abs() < 1e-9);
    }
}
