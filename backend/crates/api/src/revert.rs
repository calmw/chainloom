//! The root call determines a transaction's failure. Child errors may be caught.
use chainloom_chain::{U256, hex};
use serde_json::{Value, json};

fn word(bytes: &[u8], offset: usize) -> Option<usize> {
    let word = bytes.get(offset..offset.checked_add(32)?)?;
    usize::try_from(U256::from_be_slice(word)).ok()
}

fn reason(bytes: &[u8]) -> Option<&str> {
    let offset = word(bytes, 0)?;
    if offset != 32 {
        return None;
    }
    let len = word(bytes, offset)?;
    std::str::from_utf8(bytes.get(64..64usize.checked_add(len)?)?).ok()
}

pub fn decode(root: &Value) -> Value {
    let output = root["output"].as_str().unwrap_or_default();
    let data = output.strip_prefix("0x").unwrap_or(output);
    let bytes = hex::decode(data).unwrap_or_default();
    let args = bytes.get(4..).unwrap_or_default();
    let selector = bytes.get(..4).map(hex::encode).unwrap_or_default();
    if let Some(text) = root["revertReason"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| (selector == "08c379a0").then(|| reason(args)).flatten())
    {
        return json!({"method_id":"08c379a0","method_call":"Error(string reason)",
            "parameters":[{"name":"reason","type":"string","value":text}]});
    }
    if selector == "4e487b71" && args.len() == 32 {
        return json!({"method_id":selector,"method_call":"Panic(uint256 code)",
            "parameters":[{"name":"code","type":"uint256","value":U256::from_be_slice(args).to_string()}]});
    }
    if !data.is_empty() {
        json!({"raw":output})
    } else if let Some(error) = root["error"].as_str() {
        json!({"raw":error})
    } else {
        Value::Null
    }
}

#[test]
fn root_revert() {
    let data = format!("0x08c379a0{:064x}{:064x}626164", 32, 3);
    assert_eq!(
        decode(&json!({"output":data}))["parameters"][0]["value"],
        "bad"
    );
    assert_eq!(decode(&json!({"output":"0xdeadbeef"}))["raw"], "0xdeadbeef");
    assert_eq!(
        decode(&json!({"output":format!("0x4e487b71{:064x}",17)}))["parameters"][0]["value"],
        "17"
    );
    assert!(reason(&[255; 64]).is_none());
}
