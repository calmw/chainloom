mod http;
mod parse;
mod sources;
mod uniswap;

use anyhow::{Result, anyhow, ensure};
use parse::env;
use sources::{CoinQuote, HistoryDay};
use sqlx::PgPool;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub struct MarketConfig {
    pub native: Option<String>,
    pub secondary: Option<String>,
    pub tokens: Option<String>,
    pub native_history: Option<String>,
    pub secondary_history: Option<String>,
    pub market_cap: Option<String>,
    pub tvl: Option<String>,
}

impl MarketConfig {
    pub fn from_env() -> Result<Self> {
        let native = selected(
            "MARKET_NATIVE_COIN_SOURCE",
            env("MARKET_URL").is_some().then_some("custom"),
        )?;
        let secondary = selected(
            "MARKET_SECONDARY_COIN_SOURCE",
            env("SECONDARY_MARKET_URL").is_some().then_some("custom"),
        )?;
        let tokens = selected("MARKET_TOKENS_SOURCE", None)?;
        let native_history = selected("MARKET_NATIVE_COIN_HISTORY_SOURCE", None)?;
        let secondary_history = selected("MARKET_SECONDARY_COIN_HISTORY_SOURCE", None)?;
        let market_cap = selected("MARKET_CAP_HISTORY_SOURCE", None)?;
        let tvl = selected(
            "MARKET_TVL_HISTORY_SOURCE",
            env("MARKET_URL").is_some().then_some("custom"),
        )?;
        check(native.as_deref(), "native")?;
        check(secondary.as_deref(), "secondary")?;
        check(tokens.as_deref(), "tokens")?;
        check(native_history.as_deref(), "native_history")?;
        check(secondary_history.as_deref(), "secondary_history")?;
        check(market_cap.as_deref(), "market_cap")?;
        check(tvl.as_deref(), "tvl")?;
        Ok(Self {
            native,
            secondary,
            tokens,
            native_history,
            secondary_history,
            market_cap,
            tvl,
        })
    }
}

fn selected(name: &str, fallback: Option<&str>) -> Result<Option<String>> {
    match env(name) {
        Some(value) => {
            let value = value.trim().to_ascii_lowercase();
            ensure!(
                matches!(
                    value.as_str(),
                    "coin_gecko"
                        | "coin_market_cap"
                        | "crypto_compare"
                        | "crypto_rank"
                        | "defillama"
                        | "dia"
                        | "mobula"
                        | "ave"
                        | "uniswap_twap"
                        | "custom"
                ),
                "unknown market source"
            );
            Ok(Some(value))
        }
        None => Ok(fallback.map(str::to_string)),
    }
}

fn check(source: Option<&str>, purpose: &str) -> Result<()> {
    if let Some(source) = source {
        ensure!(
            sources::supports(source, purpose),
            "{source} cannot serve {purpose}"
        );
    }
    Ok(())
}

pub struct Market {
    client: reqwest::Client,
    pub config: MarketConfig,
}

impl Market {
    pub fn new() -> Result<Self> {
        Ok(Self {
            client: http::client()?,
            config: MarketConfig::from_env()?,
        })
    }

    pub async fn refresh_spot(&self, pool: &PgPool, rpc: Option<&str>) -> Result<()> {
        if let Some(source) = &self.config.native {
            match sources::fetch_coin(&self.client, pool, source, false, rpc).await {
                Ok(quote) => write_coin(pool, &quote, source, false).await?,
                Err(_) => tracing::warn!(source, "native coin refresh failed"),
            }
        }
        if let Some(source) = &self.config.secondary {
            match sources::fetch_coin(&self.client, pool, source, true, rpc).await {
                Ok(quote) => write_coin(pool, &quote, source, true).await?,
                Err(_) => tracing::warn!(source, "secondary coin refresh failed"),
            }
        }
        if let Some(source) = &self.config.tokens {
            match sources::fetch_tokens(&self.client, pool, source).await {
                Ok(tokens) => {
                    for token in tokens {
                        sqlx::query("SELECT record_token_market($1,$2::numeric,$3::numeric,$4::numeric,$5::numeric,$6,$7)")
                            .bind(token.contract)
                            .bind(token.price)
                            .bind(token.market_cap)
                            .bind(token.volume)
                            .bind(token.supply)
                            .bind(token.icon)
                            .bind(source)
                            .execute(pool)
                            .await?;
                    }
                }
                Err(_) => tracing::warn!(source, "token market refresh failed"),
            }
        }
        Ok(())
    }

    pub async fn refresh_history(&self, pool: &PgPool) -> Result<()> {
        let days = history_days(pool).await?;
        let mut native = BTreeMap::<String, HistoryDay>::new();
        if let Some(source) = &self.config.native_history {
            match sources::fetch_history(&self.client, source, false, days).await {
                Ok(rows) => merge_history(&mut native, rows),
                Err(_) => tracing::warn!(source, "native history refresh failed"),
            }
        }
        if let Some(source) = &self.config.market_cap {
            match sources::fetch_market_cap_history(&self.client, source, days).await {
                Ok(rows) => merge_history(&mut native, rows),
                Err(_) => tracing::warn!(source, "market cap history refresh failed"),
            }
        }
        if let Some(source) = &self.config.tvl {
            match sources::fetch_tvl_history(&self.client, source, days).await {
                Ok(rows) => {
                    if let Some(last) = rows.iter().rev().find(|r| r.tvl.is_some()) {
                        sqlx::query("UPDATE market_quotes SET tvl=$1::numeric, updated_at=now()")
                            .bind(last.tvl.clone())
                            .execute(pool)
                            .await?;
                    }
                    merge_history(&mut native, rows);
                }
                Err(_) => tracing::warn!(source, "tvl history refresh failed"),
            }
        }
        write_history(pool, native.into_values(), false).await?;

        if let Some(source) = &self.config.secondary_history {
            match sources::fetch_history(&self.client, source, true, days).await {
                Ok(rows) => write_history(pool, rows, true).await?,
                Err(_) => tracing::warn!(source, "secondary history refresh failed"),
            }
        }
        Ok(())
    }
}

async fn history_days(pool: &PgPool) -> Result<i64> {
    let first = env("MARKET_HISTORY_FIRST_FETCH_DAY_COUNT")
        .and_then(|v| v.parse().ok())
        .unwrap_or(365);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM native_market_history")
        .fetch_one(pool)
        .await
        .unwrap_or(0);
    Ok(if count < 2 { first } else { 2 })
}

fn merge_history(into: &mut BTreeMap<String, HistoryDay>, rows: Vec<HistoryDay>) {
    for row in rows {
        into.entry(row.day.clone())
            .and_modify(|cur| {
                if row.price.is_some() {
                    cur.price = row.price.clone();
                }
                if row.market_cap.is_some() {
                    cur.market_cap = row.market_cap.clone();
                }
                if row.tvl.is_some() {
                    cur.tvl = row.tvl.clone();
                }
                if row.opening.is_some() {
                    cur.opening = row.opening.clone();
                }
            })
            .or_insert(row);
    }
}

async fn write_coin(pool: &PgPool, quote: &CoinQuote, source: &str, secondary: bool) -> Result<()> {
    let price = quote
        .price
        .clone()
        .ok_or_else(|| anyhow!("missing price"))?;
    sqlx::query("SELECT record_live_coin($1::numeric,$2::numeric,$3::numeric,$4::numeric,$5::numeric,$6,$7::numeric,$8,$9)")
        .bind(price)
        .bind(quote.market_cap.clone())
        .bind(quote.tvl.clone())
        .bind(quote.total_supply.clone())
        .bind(quote.circulating_supply.clone())
        .bind(quote.image.clone())
        .bind(quote.volume.clone())
        .bind(source)
        .bind(secondary)
        .execute(pool)
        .await?;
    Ok(())
}

async fn write_history(
    pool: &PgPool,
    rows: impl IntoIterator<Item = HistoryDay>,
    secondary: bool,
) -> Result<()> {
    for row in rows {
        if row.price.is_none() && row.tvl.is_none() && row.market_cap.is_none() {
            continue;
        }
        sqlx::query("SELECT record_history_day($1::date,$2::numeric,$3::numeric,$4::numeric,$5::numeric,$6)")
            .bind(row.day)
            .bind(row.price)
            .bind(row.market_cap)
            .bind(row.tvl)
            .bind(row.opening)
            .bind(secondary)
            .execute(pool)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_capabilities() {
        assert!(sources::supports("defillama", "tvl"));
        assert!(!sources::supports("defillama", "native"));
        assert!(sources::supports("ave", "tokens"));
        assert!(!sources::supports("uniswap_twap", "tokens"));
        assert!(sources::supports("custom", "native"));
    }
}
