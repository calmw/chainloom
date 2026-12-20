//! Reconstruct ERC-4337 UserOperation fields from EntryPoint calldata.
use crate::v2;
use chainloom_chain::hex;
use serde_json::{Value as V, json};
use sqlx::PgPool;

const HANDLE_OPS_V06: [u8; 4] = [0x1f, 0xad, 0x94, 0x8c];
const HANDLE_OPS_V07: [u8; 4] = [0x76, 0x5e, 0x82, 0x7f];
const HANDLE_AGG_V06: [u8; 4] = [0x4b, 0x1d, 0x7c, 0xf5];
const HANDLE_AGG_V07: [u8; 4] = [0xdb, 0xed, 0x18, 0xe0];

#[derive(Clone, Debug)]
pub struct UserOp {
    pub sender: Vec<u8>,
    pub nonce: String,
    pub init_code: Vec<u8>,
    pub call_data: Vec<u8>,
    pub call_gas_limit: String,
    pub verification_gas_limit: String,
    pub pre_verification_gas: String,
    pub max_fee_per_gas: String,
    pub max_priority_fee_per_gas: String,
    pub paymaster_and_data: Vec<u8>,
    pub signature: Vec<u8>,
    pub packed: bool,
}

pub async fn enrich_operation(pool: &PgPool, item: &mut V) {
    let Some(tx) = item["transaction_hash"].as_str() else {
        return;
    };
    let Ok(hash) = v2::bytes(tx, 32) else {
        return;
    };
    let Ok(Some((input, from, gas_price))) = sqlx::query_as::<_, (Vec<u8>, Vec<u8>, Option<String>)>(
        "SELECT t.input, t.from_address, coalesce(r.effective_gas_price, t.gas_price)::text FROM transactions t JOIN canonical_transactions i USING(tx_hash) JOIN receipts r ON r.block_hash=i.block_hash AND r.tx_index=i.tx_index WHERE t.tx_hash=$1",
    )
    .bind(&hash)
    .fetch_optional(pool)
    .await
    else {
        return;
    };
    item["bundler"] = json!({"hash": format!("0x{}", hex::encode(&from))});
    if let Some(price) = gas_price {
        item["gas_price"] = json!(price);
    }
    let version = item["entry_point_version"].as_str().unwrap_or("");
    let Some(ops) = decode_input(&input, version) else {
        return;
    };
    let sender = item["sender"]["hash"]
        .as_str()
        .and_then(|h| v2::bytes(h, 20).ok());
    let nonce = item["nonce"]
        .as_str()
        .unwrap_or("")
        .trim_start_matches("0x");
    let matched = ops
        .iter()
        .enumerate()
        .find(|(_, op)| sender.as_ref() == Some(&op.sender) && nonce_eq(&op.nonce, nonce));
    let Some((index, op)) =
        matched.or_else(|| ops.first().map(|op| (0, op)).filter(|_| ops.len() == 1))
    else {
        return;
    };
    apply(item, op, index);
}

pub async fn enrich_list(pool: &PgPool, data: &mut V) {
    if let Some(items) = data["items"].as_array_mut() {
        for item in items {
            enrich_operation(pool, item).await;
        }
    } else if data.get("hash").is_some() {
        enrich_operation(pool, data).await;
    }
}

pub async fn factories(pool: &PgPool) -> Result<Vec<V>, axum::http::StatusCode> {
    let rows: Vec<(Vec<u8>, Vec<u8>, String)> = sqlx::query_as(
        "SELECT o.sender, t.input, coalesce(o.item->>'entry_point_version','') FROM explorer_operations o JOIN transactions t ON t.tx_hash=o.tx_hash",
    )
    .fetch_all(pool)
    .await
    .map_err(v2::db)?;
    let mut counts = std::collections::BTreeMap::<String, i64>::new();
    for (sender, input, version) in rows {
        if let Some(ops) = decode_input(&input, &version)
            && let Some(op) = ops.iter().find(|op| op.sender == sender)
            && op.init_code.len() >= 20
            && op.init_code[..20].iter().any(|b| *b != 0)
        {
            *counts
                .entry(format!("0x{}", hex::encode(&op.init_code[..20])))
                .or_default() += 1;
        }
    }
    Ok(counts
        .into_iter()
        .map(|(hash, n)| json!({"address":{"hash":hash},"operations_count":n.to_string()}))
        .collect())
}

fn apply(item: &mut V, op: &UserOp, index: usize) {
    let factory = (op.init_code.len() >= 20 && op.init_code[..20].iter().any(|b| *b != 0))
        .then(|| json!({"hash": format!("0x{}", hex::encode(&op.init_code[..20]))}));
    let paymaster = (op.paymaster_and_data.len() >= 20
        && op.paymaster_and_data[..20].iter().any(|b| *b != 0))
    .then(|| json!({"hash": format!("0x{}", hex::encode(&op.paymaster_and_data[..20]))}));
    item["sender"] = json!({"hash": format!("0x{}", hex::encode(&op.sender))});
    item["nonce"] = json!(op.nonce);
    item["call_data"] = json!(format!("0x{}", hex::encode(&op.call_data)));
    item["call_gas_limit"] = json!(op.call_gas_limit);
    item["verification_gas_limit"] = json!(op.verification_gas_limit);
    item["pre_verification_gas"] = json!(op.pre_verification_gas);
    item["max_fee_per_gas"] = json!(op.max_fee_per_gas);
    item["max_priority_fee_per_gas"] = json!(op.max_priority_fee_per_gas);
    item["signature"] = json!(format!("0x{}", hex::encode(&op.signature)));
    item["factory"] = factory.clone().unwrap_or(V::Null);
    if paymaster.is_some() {
        item["paymaster"] = paymaster.clone().unwrap();
    }
    item["sponsor_type"] = json!(if paymaster.is_some() {
        "paymaster_sponsor"
    } else {
        "wallet_deposit"
    });
    item["execute_target"] = V::Null;
    item["execute_call_data"] = V::Null;
    item["decoded_call_data"] = V::Null;
    item["decoded_execute_call_data"] = V::Null;
    item["revert_reason"] = V::Null;
    item["bundle_index"] = json!(index);
    item["index"] = json!(index);
    item["raw"] = if op.packed {
        json!({
            "sender": format!("0x{}", hex::encode(&op.sender)),
            "nonce": op.nonce.trim_start_matches("0x"),
            "init_code": format!("0x{}", hex::encode(&op.init_code)),
            "call_data": format!("0x{}", hex::encode(&op.call_data)),
            "account_gas_limits": packed_pair(&op.verification_gas_limit, &op.call_gas_limit),
            "pre_verification_gas": op.pre_verification_gas,
            "gas_fees": packed_pair(&op.max_priority_fee_per_gas, &op.max_fee_per_gas),
            "paymaster_and_data": format!("0x{}", hex::encode(&op.paymaster_and_data)),
            "signature": format!("0x{}", hex::encode(&op.signature)),
        })
    } else {
        json!({
            "sender": format!("0x{}", hex::encode(&op.sender)),
            "nonce": op.nonce.trim_start_matches("0x"),
            "init_code": format!("0x{}", hex::encode(&op.init_code)),
            "call_data": format!("0x{}", hex::encode(&op.call_data)),
            "call_gas_limit": op.call_gas_limit,
            "verification_gas_limit": op.verification_gas_limit,
            "pre_verification_gas": op.pre_verification_gas,
            "max_fee_per_gas": op.max_fee_per_gas,
            "max_priority_fee_per_gas": op.max_priority_fee_per_gas,
            "paymaster_and_data": format!("0x{}", hex::encode(&op.paymaster_and_data)),
            "signature": format!("0x{}", hex::encode(&op.signature)),
        })
    };
}

pub fn decode_input(input: &[u8], version: &str) -> Option<Vec<UserOp>> {
    if input.len() < 4 {
        return None;
    }
    let selector = &input[..4];
    let body = &input[4..];
    let packed = selector == HANDLE_OPS_V07
        || selector == HANDLE_AGG_V07
        || version.contains("0.7")
        || version.contains("0.8")
        || version.contains("0.9");
    if selector == HANDLE_OPS_V06 || selector == HANDLE_OPS_V07 {
        decode_ops(body, packed || selector == HANDLE_OPS_V07)
    } else if selector == HANDLE_AGG_V06 || selector == HANDLE_AGG_V07 {
        decode_aggregated(body, packed || selector == HANDLE_AGG_V07)
    } else if packed {
        decode_ops(body, true).or_else(|| decode_ops(body, false))
    } else {
        decode_ops(body, false).or_else(|| decode_ops(body, true))
    }
}

fn decode_ops(body: &[u8], packed: bool) -> Option<Vec<UserOp>> {
    let offset = usize_word(body, 0)?;
    decode_op_array(body, offset, packed)
}

fn decode_aggregated(body: &[u8], packed: bool) -> Option<Vec<UserOp>> {
    let offset = usize_word(body, 0)?;
    let len = usize_word(body, offset)?;
    let mut ops = Vec::new();
    for i in 0..len {
        let rel = usize_word(body, offset + 32 + i * 32)?;
        let start = offset + 32 + rel;
        let ops_offset = usize_word(body, start)?;
        ops.extend(decode_op_array(body, start + ops_offset, packed)?);
    }
    Some(ops)
}

fn decode_op_array(body: &[u8], offset: usize, packed: bool) -> Option<Vec<UserOp>> {
    let len = usize_word(body, offset)?;
    let mut ops = Vec::new();
    for i in 0..len {
        let rel = usize_word(body, offset + 32 + i * 32)?;
        ops.push(decode_op(body, offset + 32 + rel, packed)?);
    }
    Some(ops)
}

fn decode_op(body: &[u8], start: usize, packed: bool) -> Option<UserOp> {
    let sender = body.get(start + 12..start + 32)?.to_vec();
    let nonce = uint_word(body, start + 32)?;
    let init_code = dyn_bytes(body, start, start + 64)?;
    let call_data = dyn_bytes(body, start, start + 96)?;
    if packed {
        let limits = body.get(start + 128..start + 160)?;
        let fees = body.get(start + 192..start + 224)?;
        Some(UserOp {
            sender,
            nonce,
            init_code,
            call_data,
            verification_gas_limit: uint_from(&limits[..16])?,
            call_gas_limit: uint_from(&limits[16..])?,
            pre_verification_gas: uint_word(body, start + 160)?,
            max_priority_fee_per_gas: uint_from(&fees[..16])?,
            max_fee_per_gas: uint_from(&fees[16..])?,
            paymaster_and_data: dyn_bytes(body, start, start + 224)?,
            signature: dyn_bytes(body, start, start + 256)?,
            packed: true,
        })
    } else {
        Some(UserOp {
            sender,
            nonce,
            init_code,
            call_data,
            call_gas_limit: uint_word(body, start + 128)?,
            verification_gas_limit: uint_word(body, start + 160)?,
            pre_verification_gas: uint_word(body, start + 192)?,
            max_fee_per_gas: uint_word(body, start + 224)?,
            max_priority_fee_per_gas: uint_word(body, start + 256)?,
            paymaster_and_data: dyn_bytes(body, start, start + 288)?,
            signature: dyn_bytes(body, start, start + 320)?,
            packed: false,
        })
    }
}

fn dyn_bytes(body: &[u8], tuple: usize, head: usize) -> Option<Vec<u8>> {
    let rel = usize_word(body, head)?;
    let start = tuple + rel;
    let len = usize_word(body, start)?;
    body.get(start + 32..start + 32 + len).map(|b| b.to_vec())
}

fn usize_word(body: &[u8], offset: usize) -> Option<usize> {
    let word = body.get(offset..offset + 32)?;
    if word[..24].iter().any(|b| *b != 0) {
        return None;
    }
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&word[24..]);
    usize::try_from(u64::from_be_bytes(raw)).ok()
}

fn uint_word(body: &[u8], offset: usize) -> Option<String> {
    uint_from(body.get(offset..offset + 32)?)
}

fn uint_from(bytes: &[u8]) -> Option<String> {
    let mut digits = vec![0u8];
    for byte in bytes {
        let mut carry = *byte as u32;
        for digit in digits.iter_mut().rev() {
            let next = (*digit as u32) * 256 + carry;
            *digit = (next % 10) as u8;
            carry = next / 10;
        }
        while carry > 0 {
            digits.insert(0, (carry % 10) as u8);
            carry /= 10;
        }
    }
    let text = digits
        .into_iter()
        .map(|d| (b'0' + d) as char)
        .collect::<String>();
    Some(text.trim_start_matches('0').to_owned())
        .filter(|s| !s.is_empty())
        .or(Some("0".into()))
}

fn nonce_eq(decoded: &str, event_nonce: &str) -> bool {
    normalize_nonce(decoded) == normalize_nonce(event_nonce)
}

fn normalize_nonce(value: &str) -> String {
    if let Some(hex) = value.strip_prefix("0x") {
        let trimmed = hex.trim_start_matches('0');
        if trimmed.is_empty() {
            "0".into()
        } else if let Ok(n) = u128::from_str_radix(trimmed, 16) {
            n.to_string()
        } else {
            trimmed.to_ascii_lowercase()
        }
    } else {
        let trimmed = value.trim_start_matches('0');
        if trimmed.is_empty() {
            "0".into()
        } else {
            trimmed.to_owned()
        }
    }
}

fn packed_pair(high: &str, low: &str) -> String {
    let high = high.parse::<u128>().unwrap_or(0);
    let low = low.parse::<u128>().unwrap_or(0);
    format!("0x{high:032x}{low:032x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(n: u64) -> Vec<u8> {
        let mut out = vec![0u8; 32];
        out[24..].copy_from_slice(&n.to_be_bytes());
        out
    }

    fn addr(byte: u8) -> Vec<u8> {
        let mut out = vec![0u8; 32];
        out[12..].fill(byte);
        out
    }

    #[test]
    fn decodes_v06_handle_ops() {
        let mut op = Vec::new();
        op.extend(addr(0x11));
        op.extend(word(7));
        op.extend(word(11 * 32));
        op.extend(word(13 * 32));
        op.extend(word(100));
        op.extend(word(200));
        op.extend(word(300));
        op.extend(word(400));
        op.extend(word(500));
        op.extend(word(14 * 32));
        op.extend(word(15 * 32));
        op.extend(word(20));
        op.extend([0x11; 20]);
        op.extend([0u8; 12]);
        op.extend(word(0));
        op.extend(word(0));
        op.extend(word(0));
        let mut body = Vec::new();
        body.extend(word(64));
        body.extend(addr(0x22));
        body.extend(word(1));
        body.extend(word(32));
        body.extend(op);
        let mut input = HANDLE_OPS_V06.to_vec();
        input.extend(body);
        let ops = decode_input(&input, "v0.6").unwrap();
        assert_eq!(ops[0].sender, vec![0x11; 20]);
        assert_eq!(ops[0].nonce, "7");
        assert_eq!(ops[0].call_gas_limit, "100");
        assert_eq!(ops[0].init_code[..20], [0x11; 20]);
        assert!(!ops[0].packed);
    }
}
