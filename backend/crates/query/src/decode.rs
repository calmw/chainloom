use alloy_dyn_abi::{DynSolValue as D, EventExt, JsonAbiExt};
use alloy_json_abi::JsonAbi;
use chainloom_chain::{B256, hex};
use serde_json::{Value, json};
use std::sync::LazyLock;

static COMMON: LazyLock<JsonAbi> = LazyLock::new(|| {
    JsonAbi::parse([
"function transfer(address to,uint256 amount)",
"function transferFrom(address from,address to,uint256 amount)",
"function balanceOf(address account)",
"function balanceOf(address account,uint256 id)",
"function approve(address spender,uint256 amount)",
"function allowance(address owner,address spender)",
"function ownerOf(uint256 id)",
"function setApprovalForAll(address operator,bool approved)",
"function safeTransferFrom(address from,address to,uint256 id)",
"function safeTransferFrom(address from,address to,uint256 id,bytes data)",
"function safeTransferFrom(address from,address to,uint256 id,uint256 value,bytes data)",
"function safeBatchTransferFrom(address from,address to,uint256[] ids,uint256[] values,bytes data)",
"function name()","function symbol()","function decimals()","function totalSupply()",
"function deposit()","function withdraw(uint256 amount)",
"event Transfer(address indexed from,address indexed to,uint256 amount)",
"event Transfer(address indexed from,address indexed to,uint256 indexed tokenId)",
"event Approval(address indexed owner,address indexed spender,uint256 amount)",
"event Approval(address indexed owner,address indexed spender,uint256 indexed tokenId)",
"event ApprovalForAll(address indexed owner,address indexed operator,bool approved)",
"event TransferSingle(address indexed operator,address indexed from,address indexed to,uint256 id,uint256 value)",
"event TransferBatch(address indexed operator,address indexed from,address indexed to,uint256[] ids,uint256[] values)"
]).expect("built-in ABI")
});
fn display(v: &D) -> Value {
    match v {
        D::Bool(b) => json!(b),
        D::String(s) => json!(s),
        D::Uint(n, _) => json!(n.to_string()),
        D::Int(n, _) => json!(n.to_string()),
        D::FixedBytes(w, n) => json!(hex::encode_prefixed(&w[..*n])),
        D::Bytes(b) => json!(hex::encode_prefixed(b)),
        D::Address(a) => json!(a),
        D::Function(f) => json!(hex::encode_prefixed(f)),
        D::Array(a) | D::Tuple(a) | D::FixedArray(a) => {
            Value::Array(a.iter().map(display).collect())
        }
    }
}
pub fn signatures(key: &[u8]) -> Value {
    signatures_with(key, &[])
}
pub fn signatures_with(key: &[u8], extra: &[JsonAbi]) -> Value {
    let mut out = vec![];
    let mut source = "builtin";
    collect_signatures(&COMMON, key, &mut out);
    for abi in extra {
        let before = out.len();
        collect_signatures(abi, key, &mut out);
        if out.len() > before {
            source = "verified";
        }
    }
    out.sort();
    out.dedup();
    json!({"source":source,"candidates":out})
}
fn collect_signatures(abi: &JsonAbi, key: &[u8], out: &mut Vec<String>) {
    if key.len() == 4 {
        for f in abi.functions().filter(|f| f.selector().as_slice() == key) {
            out.push(f.signature());
        }
    }
    for e in abi.events().filter(|e| e.selector().as_slice() == key) {
        out.push(e.signature());
    }
}
fn method(abi: &JsonAbi, data: &[u8]) -> Vec<Value> {
    if data.len() < 4 {
        return vec![];
    }
    abi.functions()
        .filter(|f| f.selector().as_slice() == &data[..4])
        .filter_map(|f| {
            let args = f.abi_decode_input(&data[4..]).ok()?;
            if f.abi_encode_input(&args).ok()? != data {
                return None;
            }
            let params = f
                .inputs
                .iter()
                .zip(args)
                .map(|(p, v)| json!({"name":p.name,"type":p.ty,"value":display(&v)}))
                .collect::<Vec<_>>();
            Some(json!({"signature":f.signature(),"arguments":params}))
        })
        .collect()
}
fn event(abi: &JsonAbi, topics: &[B256], data: &[u8]) -> Vec<Value> {
    abi.events()
        .filter(|e| !e.anonymous && topics.first() == Some(&e.selector()))
        .filter_map(|e| {
            let d = e.decode_log_parts(topics.iter().copied(), data).ok()?;
            let encoded = d.encode_log_data();
            if encoded.data.as_ref() != data || encoded.topics() != topics {
                return None;
            }
            let mut indexed = d.indexed.iter();
            let mut body = d.body.iter();
            let params = e
                .inputs
                .iter()
                .map(|p| {
                    let v = if p.indexed {
                        indexed.next()
                    } else {
                        body.next()
                    }?;
                    Some(json!({"name":p.name,"type":p.ty,"indexed":p.indexed,"value":display(v)}))
                })
                .collect::<Option<Vec<_>>>()?;
            Some(json!({"signature":e.signature(),"arguments":params}))
        })
        .collect()
}
fn decode(row: &Value, abis: &std::collections::HashMap<String, JsonAbi>, is_log: bool) -> Value {
    let address = if is_log { &row["address"] } else { &row["to"] };
    let Some(addr) = address.as_str() else {
        return Value::Null;
    };
    let Some(raw) = row[if is_log { "data" } else { "input" }].as_str() else {
        return Value::Null;
    };
    let Ok(data) = hex::decode(raw) else {
        return Value::Null;
    };
    let topics: Vec<B256> = serde_json::from_value(row["topics"].clone()).unwrap_or_default();
    let (source, abi) = abis
        .get(addr)
        .map_or(("builtin", &*COMMON), |a| ("verified", a));
    let results = if is_log {
        event(abi, &topics, &data)
    } else {
        method(abi, &data)
    };
    if results.is_empty() {
        return Value::Null;
    }
    json!({"source":source,"candidates":results})
}
pub fn calldata(abi: Option<Value>, data: &[u8]) -> Value {
    let parsed = abi.and_then(|v| serde_json::from_value::<JsonAbi>(v).ok());
    let (source, spec) = parsed
        .as_ref()
        .map_or(("builtin", &*COMMON), |abi| ("verified", abi));
    let results = method(spec, data);
    if results.is_empty() {
        Value::Null
    } else if results.len() == 1 {
        json!({
            "method_id": hex::encode_prefixed(&data[..data.len().min(4)]),
            "method_call": results[0]["signature"],
            "parameters": results[0]["arguments"],
            "source": source
        })
    } else {
        json!({"source":source,"candidates":results})
    }
}
pub fn activity(mut tx: Value) -> Value {
    let raw = tx
        .as_object_mut()
        .and_then(|o| o.remove("abis"))
        .unwrap_or_default();
    let abis = raw
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), serde_json::from_value(v.clone()).ok()?)))
        .collect();
    tx["decoded"] = decode(&tx, &abis, false);
    for key in ["calls", "logs"] {
        for row in tx[key].as_array_mut().into_iter().flatten() {
            row["decoded"] = decode(row, &abis, key == "logs");
        }
    }
    tx
}
pub fn reader(abi: Value, data: &[u8]) -> Option<impl FnOnce(&[u8]) -> Option<Value>> {
    use alloy_dyn_abi::FunctionExt;
    use alloy_json_abi::StateMutability;
    let abi: JsonAbi = serde_json::from_value(abi).ok()?;
    let selector = data.get(..4)?;
    let mut matches = abi
        .functions()
        .filter(|f| f.selector().as_slice() == selector);
    let f = matches.next()?.clone();
    if matches.next().is_some()
        || !matches!(
            f.state_mutability,
            StateMutability::View | StateMutability::Pure
        )
    {
        return None;
    }
    let args = f.abi_decode_input(&data[4..]).ok()?;
    if f.abi_encode_input(&args).ok()? != data {
        return None;
    }
    Some(move |output: &[u8]| {
        let values = f.abi_decode_output(output).ok()?;
        if f.abi_encode_output(&values).ok()? != output {
            return None;
        }
        Some(Value::Array(values.iter().map(display).collect()))
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_transfer() {
        let mut data = hex::decode("a9059cbb").unwrap();
        assert!(method(&COMMON, &data).is_empty());
        data.extend([0; 64]);
        data[67] = 10;
        assert_eq!(method(&COMMON, &data)[0]["arguments"][1]["value"], "10");
        data.push(0);
        assert!(method(&COMMON, &data).is_empty());
    }
    #[test]
    fn verified_abi_adds_signature() {
        let abi = JsonAbi::parse(["function foo(uint256 value)"]).unwrap();
        let key = abi.functions().next().unwrap().selector();
        let body = signatures_with(key.as_slice(), &[abi]);
        assert_eq!(body["source"], "verified");
        assert_eq!(body["candidates"][0], "foo(uint256)");
    }
}
