//! Recognize canonical event layouts only. Arbitrary contracts can emit similar logs.
use chainloom_chain::{U256, hex, keccak256};
use serde_json::{Value, json};
use std::sync::LazyLock;
static EVENTS: LazyLock<[String; 3]> = LazyLock::new(|| {
    [
        "Transfer(address,address,uint256)",
        "TransferSingle(address,address,address,uint256,uint256)",
        "TransferBatch(address,address,address,uint256[],uint256[])",
    ]
    .map(|sig| hex::encode_prefixed(keccak256(sig)))
});
fn address(word: &Value) -> Option<String> {
    let w = hex::decode(word.as_str()?).ok()?;
    (w.len() == 32 && w[..12] == [0; 12]).then(|| hex::encode(&w[12..]))
}
fn items(kind: usize, topics: &[Value], data: &[u8]) -> Option<Vec<(Option<U256>, U256)>> {
    let word = |i: usize| Some(U256::from_be_slice(data.get(i * 32..i * 32 + 32)?));
    match (kind, topics.len(), data.len()) {
        (0, 3, 32) => Some(vec![(None, word(0)?)]),
        (0, 4, 0) => Some(vec![(
            Some(topics[3].as_str()?.parse().ok()?),
            U256::from(1),
        )]),
        (1, 4, 64) => Some(vec![(Some(word(0)?), word(1)?)]),
        (2, 4, len) if len >= 128 && (len - 128) % 64 == 0 => {
            let n = (len - 128) / 64;
            if word(0)? != U256::from(64)
                || word(1)? != U256::from(96 + 32 * n)
                || word(2)? != U256::from(n)
                || word(3 + n)? != U256::from(n)
            {
                return None;
            }
            (0..n)
                .map(|i| Some((Some(word(3 + i)?), word(4 + n + i)?)))
                .collect()
        }
        _ => None,
    }
}
pub fn collect(log: &Value, tx: i32, idx: i32, out: &mut Vec<Value>) -> Option<()> {
    let topics = log["topics"].as_array()?;
    let sig = topics.first()?.as_str()?;
    let kind = EVENTS.iter().position(|s| s.eq_ignore_ascii_case(sig))?;
    let data = hex::decode(log["data"].as_str()?).ok()?;
    let entries = items(kind, topics, &data)?;
    let start = if kind == 0 {
        1
    } else {
        address(&topics[1])?;
        2
    };
    let from = address(&topics[start])?;
    let to = address(&topics[start + 1])?;
    let contract = hex::encode(hex::decode(log["address"].as_str()?).ok()?);
    let standard = if kind != 0 {
        "ERC-1155"
    } else if topics.len() == 4 {
        "ERC-721"
    } else {
        "ERC-20"
    };
    for (batch, (id, amount)) in entries.into_iter().enumerate() {
        out.push(json!({"tx":tx,"idx":idx,"batch":batch,"standard":standard,"contract":contract,"sender":from,"recipient":to,"id":id.map(|n|n.to_string()),"amount":amount.to_string()}));
    }
    Some(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batch_layout() {
        let mut data = [64, 160, 2, 0, 7, 2, 9, 10]
            .into_iter()
            .flat_map(|x| U256::from(x).to_be_bytes::<32>())
            .collect::<Vec<_>>();
        let topics = vec![Value::Null; 4];
        let rows = items(2, &topics, &data).unwrap();
        assert_eq!(rows[0], (Some(U256::ZERO), U256::from(9)));
        assert_eq!(rows[1], (Some(U256::from(7)), U256::from(10)));
        data[95] = 255;
        assert!(items(2, &topics, &data).is_none());
    }
}
