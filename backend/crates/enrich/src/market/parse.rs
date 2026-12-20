use serde_json::Value;

pub fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn env_or(name: &str, fallback: &str) -> String {
    env(name).unwrap_or_else(|| fallback.to_string())
}

pub fn decimal(value: &Value) -> Option<String> {
    let raw = match value {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_string(),
        _ => return None,
    };
    if raw.is_empty() || raw.eq_ignore_ascii_case("null") {
        return None;
    }
    let parsed: f64 = raw.parse().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    Some(raw)
}

pub fn positive(value: &Value) -> Option<String> {
    let raw = decimal(value)?;
    let parsed: f64 = raw.parse().ok()?;
    (parsed > 0.).then_some(raw)
}

pub fn nonnegative(value: &Value) -> Option<String> {
    let raw = decimal(value)?;
    let parsed: f64 = raw.parse().ok()?;
    (parsed >= 0.).then_some(raw)
}

pub fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 2048)
        .map(ToOwned::to_owned)
}

pub fn image_url(value: &Value) -> Option<String> {
    let url = text(value)?;
    (url.starts_with("https://") || url.starts_with("http://")).then_some(url)
}

pub fn address_bytes(value: &str) -> Option<Vec<u8>> {
    let hex = value.trim().trim_start_matches("0x");
    if hex.len() != 40 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    chainloom_chain::hex::decode(hex).ok()
}

pub fn utc_day_from_unix(secs: i64) -> Option<String> {
    let days = secs.div_euclid(86_400);
    let datetime = time_from_days(days)?;
    Some(datetime)
}

fn time_from_days(days: i64) -> Option<String> {
    // Civil date from Unix day count, UTC.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + i64::from(m <= 2);
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

pub fn utc_day_from_ms(ms: i64) -> Option<String> {
    utc_day_from_unix(ms.div_euclid(1000))
}

pub fn today_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    utc_day_from_unix(secs).unwrap_or_else(|| "1970-01-01".into())
}

pub fn days_ago_utc(days: i64) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    utc_day_from_unix(secs - days * 86_400).unwrap_or_else(|| "1970-01-01".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decimals_and_days() {
        assert_eq!(positive(&json!(12.5)).as_deref(), Some("12.5"));
        assert_eq!(positive(&json!("0")).as_deref(), None);
        assert_eq!(utc_day_from_unix(0).as_deref(), Some("1970-01-01"));
        assert_eq!(
            utc_day_from_unix(1_704_067_200).as_deref(),
            Some("2024-01-01")
        );
    }
}
