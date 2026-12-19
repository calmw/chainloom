use anyhow::{Context, Result, ensure};
use chainloom_chain::{Address, U256, hex};
use serde_json::{Value, json};

pub fn flatten(results: &[Value], hashes: Vec<Vec<u8>>) -> Result<Value> {
    ensure!(results.len() == hashes.len(), "trace count mismatch");
    let mut rows = vec![];
    for (pos, (entry, hash)) in results.iter().zip(hashes).enumerate() {
        ensure!(
            hex::decode(entry["txHash"].as_str().context("missing trace hash")?)? == hash,
            "wrong transaction"
        );
        let root = &entry["result"];
        ensure!(root["type"].is_string(), "failed trace");
        let mut stack = vec![(root, Vec::<usize>::new(), false)];
        let mut index = 0;
        while let Some((call, path, parent_failed)) = stack.pop() {
            let error = call["error"]
                .as_str()
                .or(parent_failed.then_some("ancestor reverted"));
            if !path.is_empty() {
                let addr = |a: &Value| -> Result<Option<String>> {
                    a.as_str()
                        .map(|s| Ok(hex::encode(s.parse::<Address>()?)))
                        .transpose()
                };
                let bytes = |v: &Value| -> Result<Option<String>> {
                    v.as_str()
                        .map(|s| Ok(hex::encode(hex::decode(s)?)))
                        .transpose()
                };
                let kind = call["type"].as_str().context("missing call type")?;
                let amount = call["value"].as_str().unwrap_or("0x0").parse::<U256>()?;
                let gas = call["gasUsed"]
                    .as_str()
                    .map(str::parse::<U256>)
                    .transpose()?;
                ensure!(
                    !error.is_some_and(|e| e.contains('\0')) && !kind.contains('\0'),
                    "bad trace text"
                );
                rows.push(json!({"pos":pos,"idx":index,"path":path,"kind":kind,"src":addr(&call["from"])?,"dst":addr(&call["to"])?,"amount":amount.to_string(),"gas":gas.map(|g|g.to_string()),"input":bytes(&call["input"])?,"output":bytes(&call["output"])?,"error":error}));
                index += 1;
            }
            if let Some(children) = call.get("calls") {
                for (i, child) in children
                    .as_array()
                    .context("invalid calls")?
                    .iter()
                    .enumerate()
                    .rev()
                {
                    let mut p = path.clone();
                    p.push(i);
                    stack.push((child, p, error.is_some()));
                }
            }
        }
    }
    Ok(Value::Array(rows))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reverted() {
        let entry = json!({"txHash":"0xaa","result":{"type":"CALL","error":"reverted","calls":[{"type":"CALL","calls":[{"type":"CREATE"}]}]}});
        let rows = flatten(std::slice::from_ref(&entry), vec![vec![170]]).unwrap();
        assert_eq!(rows[1]["path"], json!([0, 0]));
        assert_eq!(rows[1]["error"], "ancestor reverted");
        assert!(flatten(&[entry], vec![vec![171]]).is_err());
    }
}
