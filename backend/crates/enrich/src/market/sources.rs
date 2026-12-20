use super::http::{self, join, with_query};
use super::parse::{
    address_bytes, days_ago_utc, env, env_or, image_url, nonnegative, positive, text, today_utc,
    utc_day_from_ms, utc_day_from_unix,
};
use super::uniswap::{self, TwapConfig};
use anyhow::{Result, anyhow, ensure};
use reqwest::Client;
use serde_json::{Value, json};
use sqlx::PgPool;

#[derive(Clone, Debug, Default)]
pub struct CoinQuote {
    pub price: Option<String>,
    pub market_cap: Option<String>,
    pub tvl: Option<String>,
    pub total_supply: Option<String>,
    pub circulating_supply: Option<String>,
    pub image: Option<String>,
    pub volume: Option<String>,
}

#[derive(Clone, Debug)]
pub struct HistoryDay {
    pub day: String,
    pub price: Option<String>,
    pub market_cap: Option<String>,
    pub tvl: Option<String>,
    pub opening: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TokenQuote {
    pub contract: Vec<u8>,
    pub price: String,
    pub market_cap: Option<String>,
    pub volume: Option<String>,
    pub supply: Option<String>,
    pub icon: Option<String>,
}

pub fn supports(source: &str, purpose: &str) -> bool {
    matches!(
        (source, purpose),
        (
            "coin_gecko",
            "native"
                | "secondary"
                | "tokens"
                | "native_history"
                | "secondary_history"
                | "market_cap"
        ) | (
            "coin_market_cap",
            "native" | "secondary" | "native_history" | "secondary_history" | "market_cap"
        ) | ("crypto_compare", "native_history" | "secondary_history")
            | (
                "crypto_rank",
                "native" | "secondary" | "tokens" | "native_history" | "secondary_history"
            )
            | ("defillama", "tvl")
            | (
                "dia",
                "native" | "secondary" | "tokens" | "native_history" | "secondary_history"
            )
            | (
                "mobula",
                "native" | "secondary" | "tokens" | "native_history" | "secondary_history"
            )
            | ("ave", "native" | "secondary" | "tokens")
            | ("uniswap_twap", "native" | "secondary")
            | ("custom", "native" | "secondary" | "tvl")
    )
}

pub async fn fetch_coin(
    client: &Client,
    pool: &PgPool,
    source: &str,
    secondary: bool,
    rpc: Option<&str>,
) -> Result<CoinQuote> {
    match source {
        "custom" => custom_coin(client, secondary).await,
        "coin_gecko" => gecko_coin(client, secondary).await,
        "coin_market_cap" => cmc_coin(client, secondary).await,
        "crypto_rank" => rank_coin(client, secondary).await,
        "dia" => dia_coin(client, secondary).await,
        "mobula" => mobula_coin(client, secondary).await,
        "ave" => ave_coin(client, secondary).await,
        "uniswap_twap" => twap_coin(rpc, secondary).await,
        _ => Err(anyhow!("unsupported coin source")),
    }
    .and_then(|q| {
        ensure!(q.price.is_some(), "missing price");
        let _ = pool;
        Ok(q)
    })
}

pub async fn fetch_history(
    client: &Client,
    source: &str,
    secondary: bool,
    days: i64,
) -> Result<Vec<HistoryDay>> {
    match source {
        "coin_gecko" => gecko_history(client, secondary, days, false).await,
        "coin_market_cap" => cmc_history(client, secondary, days, false).await,
        "crypto_compare" => compare_history(client, secondary, days).await,
        "crypto_rank" => rank_history(client, secondary, days).await,
        "dia" => dia_history(client, secondary, days).await,
        "mobula" => mobula_history(client, secondary, days).await,
        _ => Err(anyhow!("unsupported history source")),
    }
}

pub async fn fetch_market_cap_history(
    client: &Client,
    source: &str,
    days: i64,
) -> Result<Vec<HistoryDay>> {
    match source {
        "coin_gecko" => gecko_history(client, false, days, true).await,
        "coin_market_cap" => cmc_history(client, false, days, true).await,
        _ => Err(anyhow!("unsupported market cap source")),
    }
}

pub async fn fetch_tvl_history(
    client: &Client,
    source: &str,
    days: i64,
) -> Result<Vec<HistoryDay>> {
    match source {
        "defillama" => llama_tvl(client, days).await,
        "custom" => custom_tvl(client).await,
        _ => Err(anyhow!("unsupported tvl source")),
    }
}

pub async fn fetch_tokens(client: &Client, pool: &PgPool, source: &str) -> Result<Vec<TokenQuote>> {
    match source {
        "coin_gecko" => gecko_tokens(client).await,
        "crypto_rank" => rank_tokens(client).await,
        "dia" => dia_tokens(client, pool).await,
        "mobula" => mobula_tokens(client).await,
        "ave" => ave_tokens(client, pool).await,
        _ => Err(anyhow!("unsupported token source")),
    }
}

async fn custom_coin(client: &Client, secondary: bool) -> Result<CoinQuote> {
    let key = if secondary {
        "SECONDARY_MARKET_URL"
    } else {
        "MARKET_URL"
    };
    let url = env(key).ok_or_else(|| anyhow!("{key} not specified"))?;
    let q = http::get(client, http::parse_url(&url)?, &[], 16_384).await?;
    if !secondary {
        let timestamp = q["timestamp"]
            .as_i64()
            .ok_or_else(|| anyhow!("missing timestamp"))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        ensure!(
            timestamp >= now - 15 * 60 && timestamp <= now + 30,
            "invalid quote"
        );
    }
    Ok(CoinQuote {
        price: positive(&q["price"]),
        market_cap: nonnegative(&q["market_cap"]),
        tvl: nonnegative(&q["tvl"]),
        total_supply: nonnegative(&q["total_supply"]),
        circulating_supply: nonnegative(&q["circulating_supply"])
            .or(nonnegative(&q["available_supply"])),
        image: image_url(&q["image"]),
        volume: nonnegative(&q["volume_24h"]),
    })
}

async fn custom_tvl(client: &Client) -> Result<Vec<HistoryDay>> {
    let quote = custom_coin(client, false).await?;
    Ok(quote
        .tvl
        .map(|tvl| {
            vec![HistoryDay {
                day: today_utc(),
                price: None,
                market_cap: None,
                tvl: Some(tvl),
                opening: None,
            }]
        })
        .unwrap_or_default())
}

fn gecko_base() -> String {
    if env("MARKET_COINGECKO_API_KEY").is_some() {
        env_or(
            "MARKET_COINGECKO_BASE_PRO_URL",
            "https://pro-api.coingecko.com/api/v3",
        )
    } else {
        env_or(
            "MARKET_COINGECKO_BASE_URL",
            "https://api.coingecko.com/api/v3",
        )
    }
}

fn gecko_headers() -> Vec<(&'static str, String)> {
    match env("MARKET_COINGECKO_API_KEY") {
        Some(key) if gecko_base().starts_with("https://api.coingecko.com") => {
            vec![("X-Cg-Demo-Api-Key", key)]
        }
        Some(key) => vec![("X-Cg-Pro-Api-Key", key)],
        None => vec![],
    }
}

async fn gecko_coin(client: &Client, secondary: bool) -> Result<CoinQuote> {
    let id = env(if secondary {
        "MARKET_COINGECKO_SECONDARY_COIN_ID"
    } else {
        "MARKET_COINGECKO_COIN_ID"
    })
    .ok_or_else(|| anyhow!("CoinGecko coin id not specified"))?;
    let url = with_query(
        join(&gecko_base(), &format!("coins/{id}"))?,
        &[
            ("localization", "false".into()),
            ("tickers", "false".into()),
            ("market_data", "true".into()),
            ("community_data", "false".into()),
            ("developer_data", "false".into()),
            ("sparkline", "false".into()),
        ],
    );
    let data = http::get(client, url, &gecko_headers(), 1_048_576).await?;
    let market = &data["market_data"];
    Ok(CoinQuote {
        price: positive(&market["current_price"]["usd"]),
        market_cap: nonnegative(&market["market_cap"]["usd"]),
        tvl: None,
        total_supply: nonnegative(&market["total_supply"])
            .or(nonnegative(&market["circulating_supply"])),
        circulating_supply: nonnegative(&market["circulating_supply"]),
        image: image_url(&data["image"]["small"]).or(image_url(&data["image"]["thumb"])),
        volume: nonnegative(&market["total_volume"]["usd"]),
    })
}

async fn gecko_history(
    client: &Client,
    secondary: bool,
    days: i64,
    caps: bool,
) -> Result<Vec<HistoryDay>> {
    let id = env(if secondary {
        "MARKET_COINGECKO_SECONDARY_COIN_ID"
    } else {
        "MARKET_COINGECKO_COIN_ID"
    })
    .ok_or_else(|| anyhow!("CoinGecko coin id not specified"))?;
    let url = with_query(
        join(&gecko_base(), &format!("coins/{id}/market_chart"))?,
        &[("vs_currency", "usd".into()), ("days", days.to_string())],
    );
    let data = http::get(client, url, &gecko_headers(), 4_194_304).await?;
    let key = if caps { "market_caps" } else { "prices" };
    fold_gecko(data[key].as_array().cloned().unwrap_or_default(), caps)
}

fn fold_gecko(points: Vec<Value>, caps: bool) -> Result<Vec<HistoryDay>> {
    let mut rows: Vec<(i64, String)> = points
        .into_iter()
        .filter_map(|p| {
            let ts = p.get(0)?.as_i64()?;
            let value = if caps {
                nonnegative(p.get(1)?)
            } else {
                positive(p.get(1)?)
            }?;
            Some((ts, value))
        })
        .collect();
    rows.sort_by_key(|r| r.0);
    let mut out = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        let day = utc_day_from_ms(rows[i].0).ok_or_else(|| anyhow!("bad history day"))?;
        let start = i;
        while i < rows.len() && utc_day_from_ms(rows[i].0).as_deref() == Some(day.as_str()) {
            i += 1;
        }
        let opening = rows[start].1.clone();
        let closing = if i < rows.len() {
            rows[i].1.clone()
        } else {
            rows[i - 1].1.clone()
        };
        out.push(HistoryDay {
            day,
            price: (!caps).then_some(closing.clone()),
            market_cap: caps.then_some(closing),
            tvl: None,
            opening: Some(opening),
        });
    }
    Ok(out)
}

async fn gecko_tokens(client: &Client) -> Result<Vec<TokenQuote>> {
    let platform = env("MARKET_COINGECKO_PLATFORM_ID")
        .ok_or_else(|| anyhow!("CoinGecko platform not specified"))?;
    let list = http::get(
        client,
        with_query(
            join(&gecko_base(), "coins/list")?,
            &[("include_platform", "true".into())],
        ),
        &gecko_headers(),
        8_388_608,
    )
    .await?;
    let mut mapped = Vec::new();
    for coin in list.as_array().cloned().unwrap_or_default() {
        let Some(id) = text(&coin["id"]) else {
            continue;
        };
        let Some(addr) = coin["platforms"][&platform]
            .as_str()
            .and_then(address_bytes)
        else {
            continue;
        };
        mapped.push((id, addr));
    }
    let mut out = Vec::new();
    for chunk in mapped.chunks(250) {
        let ids = chunk
            .iter()
            .map(|c| c.0.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let url = with_query(
            join(&gecko_base(), "coins/markets")?,
            &[
                ("vs_currency", "usd".into()),
                ("ids", ids),
                ("per_page", chunk.len().to_string()),
                ("page", "1".into()),
            ],
        );
        let markets = http::get(client, url, &gecko_headers(), 2_097_152).await?;
        let by_id: std::collections::HashMap<_, _> = markets
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| Some((text(&row["id"])?, row)))
            .collect();
        for (id, addr) in chunk {
            let Some(row) = by_id.get(id) else { continue };
            let Some(price) = positive(&row["current_price"]) else {
                continue;
            };
            out.push(TokenQuote {
                contract: addr.clone(),
                price,
                market_cap: nonnegative(&row["market_cap"]),
                volume: nonnegative(&row["total_volume"]),
                supply: nonnegative(&row["circulating_supply"]),
                icon: image_url(&row["image"]),
            });
        }
    }
    Ok(out)
}

fn cmc_headers() -> Vec<(&'static str, String)> {
    env("MARKET_COINMARKETCAP_API_KEY")
        .map(|key| vec![("X-CMC_PRO_API_KEY", key)])
        .unwrap_or_default()
}

async fn cmc_coin(client: &Client, secondary: bool) -> Result<CoinQuote> {
    let id = env(if secondary {
        "MARKET_COINMARKETCAP_SECONDARY_COIN_ID"
    } else {
        "MARKET_COINMARKETCAP_COIN_ID"
    })
    .ok_or_else(|| anyhow!("CoinMarketCap coin id not specified"))?;
    let url = with_query(
        join(
            &env_or(
                "MARKET_COINMARKETCAP_BASE_URL",
                "https://pro-api.coinmarketcap.com/v2",
            ),
            "cryptocurrency/quotes/latest",
        )?,
        &[
            ("id", id),
            ("convert_id", "2781".into()),
            ("aux", "circulating_supply,total_supply".into()),
        ],
    );
    let data = http::get(client, url, &cmc_headers(), 1_048_576).await?;
    let coin = data["data"]
        .as_object()
        .and_then(|m| m.values().next())
        .cloned()
        .unwrap_or(Value::Null);
    let quote = &coin["quote"]["2781"];
    Ok(CoinQuote {
        price: positive(&quote["price"]),
        market_cap: nonnegative(&quote["market_cap"]),
        tvl: nonnegative(&quote["tvl"]),
        total_supply: nonnegative(&coin["total_supply"])
            .or(nonnegative(&coin["circulating_supply"])),
        circulating_supply: nonnegative(&coin["circulating_supply"]),
        image: None,
        volume: nonnegative(&quote["volume_24h"]),
    })
}

async fn cmc_history(
    client: &Client,
    secondary: bool,
    days: i64,
    caps: bool,
) -> Result<Vec<HistoryDay>> {
    let id = env(if secondary {
        "MARKET_COINMARKETCAP_SECONDARY_COIN_ID"
    } else {
        "MARKET_COINMARKETCAP_COIN_ID"
    })
    .ok_or_else(|| anyhow!("CoinMarketCap coin id not specified"))?;
    let url = with_query(
        join(
            &env_or(
                "MARKET_COINMARKETCAP_BASE_URL",
                "https://pro-api.coinmarketcap.com/v2",
            ),
            "cryptocurrency/quotes/historical",
        )?,
        &[
            ("id", id),
            ("count", days.to_string()),
            ("interval", "daily".into()),
            ("convert_id", "2781".into()),
            (
                "aux",
                if caps {
                    "market_cap".into()
                } else {
                    "price".into()
                },
            ),
        ],
    );
    let data = http::get(client, url, &cmc_headers(), 4_194_304).await?;
    let quotes = data["data"]["quotes"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for (i, row) in quotes.iter().enumerate() {
        let Some(day) = row["timestamp"]
            .as_str()
            .and_then(|s| s.get(0..10).map(ToOwned::to_owned))
        else {
            continue;
        };
        let quote = &row["quote"]["2781"];
        let opening = if caps {
            nonnegative(&quote["market_cap"])
        } else {
            positive(&quote["price"])
        };
        let next = quotes.get(i + 1).map(|n| &n["quote"]["2781"]);
        let closing = next
            .and_then(|q| {
                if caps {
                    nonnegative(&q["market_cap"])
                } else {
                    positive(&q["price"])
                }
            })
            .or(opening.clone());
        out.push(HistoryDay {
            day,
            price: (!caps).then_some(closing.clone()).flatten(),
            market_cap: caps.then_some(closing).flatten(),
            tvl: None,
            opening,
        });
    }
    Ok(out)
}

async fn compare_history(client: &Client, secondary: bool, days: i64) -> Result<Vec<HistoryDay>> {
    let symbol = if secondary {
        env("MARKET_CRYPTOCOMPARE_SECONDARY_COIN_SYMBOL")
    } else {
        env("MARKET_CRYPTOCOMPARE_COIN_SYMBOL").or_else(|| env("NETWORK_CURRENCY_SYMBOL"))
    }
    .ok_or_else(|| anyhow!("CryptoCompare coin symbol not specified"))?;
    let mut headers = Vec::new();
    if let Some(key) = env("MARKET_CRYPTOCOMPARE_API_KEY") {
        headers.push(("Authorization", format!("Apikey {key}")));
    }
    let url = with_query(
        join(
            &env_or(
                "MARKET_CRYPTOCOMPARE_BASE_URL",
                "https://min-api.cryptocompare.com",
            ),
            "data/v2/histoday",
        )?,
        &[
            ("fsym", symbol),
            ("limit", days.to_string()),
            ("tsym", "USD".into()),
        ],
    );
    let data = http::get(client, url, &headers, 2_097_152).await?;
    let mut out = Vec::new();
    for item in data["Data"]["Data"].as_array().cloned().unwrap_or_default() {
        let Some(ts) = item["time"].as_i64() else {
            continue;
        };
        let Some(day) = utc_day_from_unix(ts) else {
            continue;
        };
        out.push(HistoryDay {
            day,
            price: positive(&item["close"]),
            market_cap: None,
            tvl: None,
            opening: positive(&item["open"]),
        });
    }
    Ok(out)
}

fn rank_base() -> String {
    env_or("MARKET_CRYPTORANK_BASE_URL", "https://api.cryptorank.io")
        .trim_end_matches('/')
        .trim_end_matches("/v1")
        .trim_end_matches("/v3")
        .to_string()
}

fn rank_headers() -> Vec<(&'static str, String)> {
    env("MARKET_CRYPTORANK_API_KEY")
        .map(|key| vec![("X-Api-Key", key)])
        .unwrap_or_default()
}

async fn rank_coin(client: &Client, secondary: bool) -> Result<CoinQuote> {
    let id = env(if secondary {
        "MARKET_CRYPTORANK_SECONDARY_COIN_ID"
    } else {
        "MARKET_CRYPTORANK_COIN_ID"
    })
    .ok_or_else(|| anyhow!("CryptoRank coin id not specified"))?;
    let url = with_query(
        join(&rank_base(), &format!("v3/currencies/{id}"))?,
        &[("convert", "USD".into())],
    );
    let data = http::get(client, url, &rank_headers(), 1_048_576).await?;
    let coin = &data["data"];
    Ok(CoinQuote {
        price: positive(&coin["price"]),
        market_cap: nonnegative(&coin["marketCap"]),
        tvl: None,
        total_supply: nonnegative(&coin["totalSupply"]).or(nonnegative(&coin["circulatingSupply"])),
        circulating_supply: nonnegative(&coin["circulatingSupply"]),
        image: image_url(&coin["imageUrl"]),
        volume: nonnegative(&coin["volume24h"]),
    })
}

async fn rank_history(client: &Client, secondary: bool, days: i64) -> Result<Vec<HistoryDay>> {
    let id = env(if secondary {
        "MARKET_CRYPTORANK_SECONDARY_COIN_ID"
    } else {
        "MARKET_CRYPTORANK_COIN_ID"
    })
    .ok_or_else(|| anyhow!("CryptoRank coin id not specified"))?;
    let url = with_query(
        join(&rank_base(), &format!("v3/currencies/{id}/sparkline"))?,
        &[
            ("interval", "1d".into()),
            ("from", days_ago_utc(days)),
            ("to", today_utc()),
            ("sortOrder", "asc".into()),
        ],
    );
    let data = http::get(client, url, &rank_headers(), 2_097_152).await?;
    let points = data["data"].as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    for (i, point) in points.iter().enumerate() {
        let Some(ts) = point["time"].as_i64() else {
            continue;
        };
        let Some(day) = utc_day_from_ms(ts) else {
            continue;
        };
        let opening = positive(&point["price"]);
        let closing = points
            .get(i + 1)
            .and_then(|n| positive(&n["price"]))
            .or(opening.clone());
        out.push(HistoryDay {
            day,
            price: closing,
            market_cap: None,
            tvl: None,
            opening,
        });
    }
    Ok(out)
}

async fn rank_tokens(client: &Client) -> Result<Vec<TokenQuote>> {
    let platform = env("MARKET_CRYPTORANK_PLATFORM_ID")
        .ok_or_else(|| anyhow!("CryptoRank platform not specified"))?;
    let mut skip = 0;
    let mut out = Vec::new();
    loop {
        let mut url = join(
            &rank_base(),
            &format!("v1/dedicated/blockscout/currencies/contracts/{platform}"),
        )?;
        url = with_query(url, &[("limit", "100".into()), ("skip", skip.to_string())]);
        if let Some(key) = env("MARKET_CRYPTORANK_API_KEY") {
            url = with_query(url, &[("api_key", key)]);
        }
        let data = http::get(client, url, &[], 2_097_152).await?;
        let rows = data["data"].as_array().cloned().unwrap_or_default();
        let n = rows.len();
        for token in rows {
            let Some(price) = positive(&token["priceUSD"]) else {
                continue;
            };
            let Some(contracts) = token["contracts"].as_array() else {
                continue;
            };
            for contract in contracts {
                if contract["chainId"]
                    .as_i64()
                    .map(|v| v.to_string())
                    .as_deref()
                    != Some(platform.as_str())
                    && contract["chainId"].as_str() != Some(platform.as_str())
                {
                    continue;
                }
                let Some(addr) = contract["address"].as_str().and_then(address_bytes) else {
                    continue;
                };
                let supply = nonnegative(&token["circulatingSupply"]);
                let cap = match (&supply, price.parse::<f64>().ok()) {
                    (Some(s), Some(p)) => s.parse::<f64>().ok().map(|v| (v * p).to_string()),
                    _ => None,
                };
                out.push(TokenQuote {
                    contract: addr,
                    price: price.clone(),
                    market_cap: cap,
                    volume: nonnegative(&token["volume24hUSD"]),
                    supply,
                    icon: None,
                });
            }
        }
        if n < 100 {
            break;
        }
        skip += 100;
        if skip > 5_000 {
            break;
        }
    }
    Ok(out)
}

async fn dia_coin(client: &Client, secondary: bool) -> Result<CoinQuote> {
    let blockchain =
        env("MARKET_DIA_BLOCKCHAIN").ok_or_else(|| anyhow!("DIA blockchain not specified"))?;
    let address = env(if secondary {
        "MARKET_DIA_SECONDARY_COIN_ADDRESS_HASH"
    } else {
        "MARKET_DIA_COIN_ADDRESS_HASH"
    })
    .ok_or_else(|| anyhow!("DIA coin address not specified"))?;
    let url = join(
        &env_or("MARKET_DIA_BASE_URL", "https://api.diadata.org/v1"),
        &format!("assetQuotation/{blockchain}/{address}"),
    )?;
    let data = http::get(client, url, &[], 262_144).await?;
    Ok(CoinQuote {
        price: positive(&data["Price"]),
        market_cap: None,
        tvl: None,
        total_supply: None,
        circulating_supply: None,
        image: None,
        volume: nonnegative(&data["VolumeYesterdayUSD"]),
    })
}

async fn dia_history(client: &Client, secondary: bool, days: i64) -> Result<Vec<HistoryDay>> {
    let blockchain =
        env("MARKET_DIA_BLOCKCHAIN").ok_or_else(|| anyhow!("DIA blockchain not specified"))?;
    let address = env(if secondary {
        "MARKET_DIA_SECONDARY_COIN_ADDRESS_HASH"
    } else {
        "MARKET_DIA_COIN_ADDRESS_HASH"
    })
    .ok_or_else(|| anyhow!("DIA coin address not specified"))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let url = with_query(
        join(
            &env_or("MARKET_DIA_BASE_URL", "https://api.diadata.org/v1"),
            &format!("assetChartPoints/MA120/{blockchain}/{address}"),
        )?,
        &[
            ("starttime", (now - days * 86_400).to_string()),
            ("endtime", now.to_string()),
        ],
    );
    let data = http::get(client, url, &[], 4_194_304).await?;
    let values = data["DataPoints"][0]["Series"][0]["values"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut by_day = std::collections::BTreeMap::<String, HistoryDay>::new();
    for value in values {
        let Some(time) = value.get(0).and_then(Value::as_str) else {
            continue;
        };
        let Some(day) = time.get(0..10).map(ToOwned::to_owned) else {
            continue;
        };
        let price = value
            .get(
                value
                    .as_array()
                    .map(|a| a.len().saturating_sub(1))
                    .unwrap_or(0),
            )
            .and_then(positive);
        let Some(price) = price else { continue };
        by_day
            .entry(day.clone())
            .and_modify(|row| {
                row.opening = Some(price.clone());
                row.price = Some(price.clone());
            })
            .or_insert(HistoryDay {
                day,
                price: Some(price.clone()),
                market_cap: None,
                tvl: None,
                opening: Some(price),
            });
    }
    Ok(by_day.into_values().collect())
}

async fn dia_tokens(client: &Client, pool: &PgPool) -> Result<Vec<TokenQuote>> {
    let blockchain =
        env("MARKET_DIA_BLOCKCHAIN").ok_or_else(|| anyhow!("DIA blockchain not specified"))?;
    let coin = env("MARKET_DIA_COIN_ADDRESS_HASH")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let listed = http::get(
        client,
        with_query(
            join(
                &env_or("MARKET_DIA_BASE_URL", "https://api.diadata.org/v1"),
                "quotedAssets",
            )?,
            &[("blockchain", blockchain.clone())],
        ),
        &[],
        4_194_304,
    )
    .await?;
    let known: Vec<Vec<u8>> = sqlx::query_scalar("SELECT contract FROM token_registry")
        .fetch_all(pool)
        .await?;
    let known: std::collections::HashSet<_> = known.into_iter().collect();
    let mut out = Vec::new();
    for asset in listed.as_array().cloned().unwrap_or_default() {
        let Some(address) = asset["Asset"]["Address"].as_str() else {
            continue;
        };
        if address.eq_ignore_ascii_case(&coin) {
            continue;
        }
        let Some(bytes) = address_bytes(address) else {
            continue;
        };
        if !known.contains(&bytes) {
            continue;
        }
        let url = join(
            &env_or("MARKET_DIA_BASE_URL", "https://api.diadata.org/v1"),
            &format!("assetQuotation/{blockchain}/{address}"),
        )?;
        let Ok(data) = http::get(client, url, &[], 262_144).await else {
            continue;
        };
        let Some(price) = positive(&data["Price"]) else {
            continue;
        };
        out.push(TokenQuote {
            contract: bytes,
            price,
            market_cap: None,
            volume: nonnegative(&data["VolumeYesterdayUSD"]),
            supply: None,
            icon: None,
        });
        if out.len() >= 80 {
            break;
        }
    }
    Ok(out)
}

fn mobula_headers() -> Vec<(&'static str, String)> {
    env("MARKET_MOBULA_API_KEY")
        .map(|key| vec![("Authorization", key)])
        .unwrap_or_default()
}

async fn mobula_coin(client: &Client, secondary: bool) -> Result<CoinQuote> {
    let id = env(if secondary {
        "MARKET_MOBULA_SECONDARY_COIN_ID"
    } else {
        "MARKET_MOBULA_COIN_ID"
    })
    .ok_or_else(|| anyhow!("Mobula coin id not specified"))?;
    let url = with_query(
        join(
            &env_or("MARKET_MOBULA_BASE_URL", "https://api.mobula.io/api/1"),
            "market/data",
        )?,
        &[("asset", id)],
    );
    let data = http::get(client, url, &mobula_headers(), 1_048_576).await?;
    let coin = &data["data"];
    Ok(CoinQuote {
        price: positive(&coin["price"]),
        market_cap: nonnegative(&coin["market_cap"]),
        tvl: None,
        total_supply: nonnegative(&coin["total_supply"])
            .or(nonnegative(&coin["circulating_supply"])),
        circulating_supply: nonnegative(&coin["circulating_supply"]),
        image: image_url(&coin["logo"]),
        volume: nonnegative(&coin["off_chain_volume"]),
    })
}

async fn mobula_history(client: &Client, secondary: bool, days: i64) -> Result<Vec<HistoryDay>> {
    let id = env(if secondary {
        "MARKET_MOBULA_SECONDARY_COIN_ID"
    } else {
        "MARKET_MOBULA_COIN_ID"
    })
    .ok_or_else(|| anyhow!("Mobula coin id not specified"))?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let url = with_query(
        join(
            &env_or("MARKET_MOBULA_BASE_URL", "https://api.mobula.io/api/1"),
            "market/history",
        )?,
        &[
            ("asset", id),
            ("from", (now_ms - days * 86_400_000).to_string()),
        ],
    );
    let data = http::get(client, url, &mobula_headers(), 4_194_304).await?;
    let mut out = Vec::new();
    for point in data["data"]["price_history"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let Some(ts) = point.get(0).and_then(Value::as_i64) else {
            continue;
        };
        let Some(day) = utc_day_from_ms(ts) else {
            continue;
        };
        let price = point.get(1).and_then(positive);
        out.push(HistoryDay {
            day,
            price: price.clone(),
            market_cap: None,
            tvl: None,
            opening: price,
        });
    }
    Ok(out)
}

async fn mobula_tokens(client: &Client) -> Result<Vec<TokenQuote>> {
    let platform =
        env("MARKET_MOBULA_PLATFORM_ID").ok_or_else(|| anyhow!("Mobula platform not specified"))?;
    let mut offset = 0;
    let mut out = Vec::new();
    loop {
        let url = with_query(
            join(
                &env_or("MARKET_MOBULA_BASE_URL", "https://api.mobula.io/api/1"),
                "market/query",
            )?,
            &[
                ("sortBy", "market_cap".into()),
                ("blockchain", platform.clone()),
                ("limit", "100".into()),
                ("offset", offset.to_string()),
            ],
        );
        let data = http::get(client, url, &mobula_headers(), 2_097_152).await?;
        let rows = data.as_array().cloned().unwrap_or_default();
        let n = rows.len();
        for token in rows {
            let Some(price) = positive(&token["price"]) else {
                continue;
            };
            let Some(addr) = token["contracts"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(|c| c["address"].as_str())
                .and_then(address_bytes)
            else {
                continue;
            };
            out.push(TokenQuote {
                contract: addr,
                price,
                market_cap: nonnegative(&token["market_cap"]),
                volume: nonnegative(&token["off_chain_volume"]),
                supply: nonnegative(&token["circulating_supply"]),
                icon: image_url(&token["logo"]),
            });
        }
        if n < 100 {
            break;
        }
        offset += 100;
        if offset > 5_000 {
            break;
        }
    }
    Ok(out)
}

async fn llama_tvl(client: &Client, days: i64) -> Result<Vec<HistoryDay>> {
    let id = env("MARKET_DEFILLAMA_COIN_ID")
        .ok_or_else(|| anyhow!("DefiLlama coin id not specified"))?;
    let base = if let Some(key) = env("MARKET_DEFILLAMA_API_KEY") {
        format!("https://pro-api.llama.fi/{key}/api/v2")
    } else {
        "https://api.llama.fi/v2".into()
    };
    let url = join(&base, &format!("historicalChainTvl/{id}"))?;
    let data = http::get(client, url, &[], 4_194_304).await?;
    let cutoff = days_ago_utc(days);
    let mut out = Vec::new();
    for row in data.as_array().cloned().unwrap_or_default() {
        let Some(ts) = row["date"].as_i64() else {
            continue;
        };
        let Some(day) = utc_day_from_unix(ts) else {
            continue;
        };
        if day < cutoff {
            continue;
        }
        out.push(HistoryDay {
            day,
            price: None,
            market_cap: None,
            tvl: nonnegative(&row["tvl"]),
            opening: None,
        });
    }
    Ok(out)
}

fn ave_headers() -> Result<Vec<(&'static str, String)>> {
    let key = env("MARKET_AVE_API_KEY").ok_or_else(|| anyhow!("AVE API key not specified"))?;
    Ok(vec![("X-API-KEY", key)])
}

fn ave_id(address: &str) -> Result<String> {
    if address.contains('-') {
        return Ok(address.to_string());
    }
    let chain = env("MARKET_AVE_CHAIN").ok_or_else(|| anyhow!("AVE chain not specified"))?;
    Ok(format!("{address}-{chain}"))
}

async fn ave_prices(client: &Client, ids: &[String]) -> Result<Value> {
    let url = join(
        &env_or("MARKET_AVE_BASE_URL", "https://prod.ave-api.com"),
        "v2/tokens/price",
    )?;
    http::post(
        client,
        url,
        &ave_headers()?,
        &json!({"token_ids": ids, "tvl_min": 0, "tx_24h_volume_min": 0}),
        1_048_576,
    )
    .await
}

fn ave_row<'a>(data: &'a Value, id: &str) -> Option<&'a Value> {
    data.get("data")
        .and_then(|d| d.get(id).or_else(|| d.get(id.to_ascii_lowercase())))
        .or_else(|| data.get(id))
}

async fn ave_coin(client: &Client, secondary: bool) -> Result<CoinQuote> {
    let id = if secondary {
        env("MARKET_AVE_SECONDARY_TOKEN_ID")
            .or_else(|| env("MARKET_AVE_SECONDARY_TOKEN").and_then(|a| ave_id(&a).ok()))
    } else {
        env("MARKET_AVE_NATIVE_TOKEN_ID")
            .or_else(|| env("MARKET_AVE_WRAPPED_NATIVE").and_then(|a| ave_id(&a).ok()))
    }
    .ok_or_else(|| anyhow!("AVE token id not specified"))?;
    let data = ave_prices(client, std::slice::from_ref(&id)).await?;
    let row = ave_row(&data, &id).ok_or_else(|| anyhow!("AVE price missing"))?;
    Ok(CoinQuote {
        price: positive(&row["current_price_usd"]),
        market_cap: nonnegative(&row["market_cap"]),
        tvl: None,
        total_supply: None,
        circulating_supply: None,
        image: None,
        volume: nonnegative(&row["tx_volume_u_24h"]),
    })
}

async fn ave_tokens(client: &Client, pool: &PgPool) -> Result<Vec<TokenQuote>> {
    let chain = env("MARKET_AVE_CHAIN").ok_or_else(|| anyhow!("AVE chain not specified"))?;
    let contracts: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT contract FROM token_registry ORDER BY contract LIMIT 400")
            .fetch_all(pool)
            .await?;
    let mut out = Vec::new();
    for chunk in contracts.chunks(200) {
        let ids: Vec<String> = chunk
            .iter()
            .map(|c| format!("0x{}-{chain}", chainloom_chain::hex::encode(c)))
            .collect();
        let data = ave_prices(client, &ids).await?;
        for (contract, id) in chunk.iter().zip(ids) {
            let Some(row) = ave_row(&data, &id) else {
                continue;
            };
            let Some(price) = positive(&row["current_price_usd"]) else {
                continue;
            };
            out.push(TokenQuote {
                contract: contract.clone(),
                price,
                market_cap: nonnegative(&row["market_cap"]),
                volume: nonnegative(&row["tx_volume_u_24h"]),
                supply: None,
                icon: None,
            });
        }
    }
    Ok(out)
}

async fn twap_coin(rpc: Option<&str>, secondary: bool) -> Result<CoinQuote> {
    let rpc = rpc
        .map(ToOwned::to_owned)
        .or_else(|| env("WORKER_RPC_URL"))
        .or_else(|| env("RPC_URL"))
        .ok_or_else(|| anyhow!("RPC_URL not specified"))?;
    let cfg = if secondary {
        TwapConfig::secondary()?
    } else {
        TwapConfig::native()?
    };
    let price = uniswap::quote(&rpc, &cfg).await?;
    Ok(CoinQuote {
        price: Some(price),
        ..CoinQuote::default()
    })
}
