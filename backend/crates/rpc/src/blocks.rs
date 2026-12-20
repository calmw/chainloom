use super::*;
use anyhow::{Context, ensure};
use chainloom_chain::Bundle;
use serde_json::Value;
use std::collections::HashSet;

fn hash(v: &Value) -> Result<B256> {
    Ok(v.as_str().context("hash missing")?.parse()?)
}
fn num(v: &Value) -> Result<u64> {
    quantity(v.as_str().context("quantity missing")?)
}
fn array(v: &Value) -> Result<&Vec<Value>> {
    v.as_array().context("array missing")
}

impl AlloyProvider {
    pub async fn at(&self, height: u64) -> Result<BlockRef> {
        let h = self.header(&format!("{height:#x}")).await?;
        ensure!(h.number == height, "wrong header height");
        Ok(h)
    }

    async fn receipts(&self, tag: &str, txs: &[Value]) -> Result<Vec<Value>> {
        if txs.is_empty() {
            return Ok(vec![]);
        }
        if txs.len() <= 200 {
            match self
                .0
                .request::<_, Option<Vec<Value>>>("eth_getBlockReceipts", (tag,))
                .await
            {
                Ok(Some(rows)) => return Ok(rows),
                Ok(None) => anyhow::bail!("receipts unavailable"),
                Err(e)
                    if e.as_error_resp()
                        .is_some_and(|e| matches!(e.code, -32601 | -32602))
                        || e.as_transport_err()
                            .and_then(|e| e.as_http_error())
                            .is_some_and(|h| h.status == 413) => {}
                Err(_) => anyhow::bail!("block receipt transport failed"),
            }
        }
        let mut out = Vec::with_capacity(txs.len());
        let mut width = 32;
        while out.len() < txs.len() {
            let chunk = &txs[out.len()..(out.len() + width).min(txs.len())];
            let mut batch = self.0.new_batch();
            let mut pending = vec![];
            for tx in chunk {
                pending.push(
                    batch.add_call::<_, Value>(
                        "eth_getTransactionReceipt",
                        &(hash(&tx["hash"])?,),
                    )?,
                );
            }
            match batch.send().await {
                Ok(()) => {
                    for item in pending {
                        out.push(
                            item.await
                                .map_err(|_| anyhow::anyhow!("receipt batch item failed"))?,
                        );
                    }
                }
                Err(e)
                    if width > 1
                        && e.as_transport_err()
                            .and_then(|e| e.as_http_error())
                            .is_some_and(|h| h.status == 413) =>
                {
                    width /= 2;
                }
                Err(e)
                    if e.as_transport_err()
                        .and_then(|e| e.as_http_error())
                        .is_some_and(|h| matches!(h.status, 400 | 413))
                        || e.as_error_resp()
                            .is_some_and(|e| matches!(e.code, -32602..=-32600)) =>
                {
                    for tx in chunk {
                        let r: Value = self
                            .0
                            .request("eth_getTransactionReceipt", (hash(&tx["hash"])?,))
                            .await
                            .map_err(|_| anyhow::anyhow!("transaction receipt failed"))?;
                        out.push(r);
                    }
                }
                Err(_) => anyhow::bail!("batch transport failed"),
            }
        }
        Ok(out)
    }

    pub async fn fetch(&self, height: u64) -> Result<Bundle> {
        let tag = format!("{height:#x}");
        let block: Value = self
            .0
            .request("eth_getBlockByNumber", (&tag, true))
            .await
            .map_err(|_| anyhow::anyhow!("block fetch failed"))?;
        ensure!(num(&block["number"])? == height, "height mismatch");
        let header = BlockRef {
            number: height,
            hash: hash(&block["hash"])?,
        };
        let parent = hash(&block["parentHash"])?;
        let txs = array(&block["transactions"])?;
        let mut receipts = self.receipts(&tag, txs).await?;
        ensure!(txs.len() == receipts.len(), "incomplete receipts");
        receipts.sort_by_key(|r| num(&r["transactionIndex"]).unwrap_or(u64::MAX));
        let mut indices = HashSet::new();
        for (i, (tx, r)) in txs.iter().zip(&receipts).enumerate() {
            let expected = hash(&tx["hash"])?;
            ensure!(hash(&r["transactionHash"])? == expected, "wrong receipt");
            for v in [tx, r].into_iter().chain(array(&r["logs"])?) {
                ensure!(
                    hash(&v["blockHash"])? == header.hash
                        && num(&v["blockNumber"])? == height
                        && num(&v["transactionIndex"])? == i as u64,
                    "foreign block or transaction"
                );
            }
            for log in array(&r["logs"])? {
                ensure!(
                    hash(&log["transactionHash"])? == expected
                        && log["removed"] != true
                        && indices.insert(num(&log["logIndex"])?)
                        && array(&log["topics"])?.len() <= 4,
                    "invalid log"
                );
            }
        }
        Ok(Bundle {
            header,
            parent,
            block,
            receipts,
        })
    }
}

impl AlloyProvider {
    pub async fn code_at(&self, address: chainloom_chain::Address, block: B256) -> Result<Vec<u8>> {
        let tag = serde_json::json!({"blockHash":block,"requireCanonical":true});
        let response: String = self
            .0
            .request("eth_getCode", (address, tag))
            .await
            .map_err(|_| anyhow::anyhow!("code lookup failed"))?;
        Ok(chainloom_chain::hex::decode(
            response.strip_prefix("0x").context("invalid bytecode")?,
        )?)
    }
}

use chainloom_chain::{Address, U256, hex};
pub struct TokenMetadata {
    pub name: Option<String>,
    pub symbol: Option<String>,
    pub decimals: u8,
    pub supply: U256,
}
fn abi_text(bytes: Vec<u8>) -> Option<String> {
    abi_string(bytes, 1024)
}
fn abi_string(bytes: Vec<u8>, max: usize) -> Option<String> {
    let data = if bytes.len() == 32 {
        &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(32)]
    } else {
        if bytes.len() < 64 || U256::from_be_slice(&bytes[..32]) != U256::from(32) {
            return None;
        }
        let len = usize::try_from(U256::from_be_slice(&bytes[32..64])).ok()?;
        if len > max {
            return None;
        }
        bytes.get(64..64 + len)?
    };
    let text = std::str::from_utf8(data).ok()?;
    (!text.contains('\0')).then(|| text.to_owned())
}
impl AlloyProvider {
    pub async fn balance_at(&self, a: Address, b: B256) -> Result<U256> {
        let tag = serde_json::json!({"blockHash":b,"requireCanonical":true});
        let v: String = self
            .0
            .request("eth_getBalance", (a, tag))
            .await
            .map_err(|_| anyhow::anyhow!("balance unavailable"))?;
        Ok(v.parse()?)
    }
    pub async fn call(&self, a: Address, b: B256, data: &str) -> Result<Vec<u8>> {
        let tag = serde_json::json!({"blockHash":b,"requireCanonical":true});
        let req = serde_json::json!({"to":a,"data":data,"gas":"0x30d40"});
        let v: String = self
            .0
            .request("eth_call", (req, tag))
            .await
            .map_err(|_| anyhow::anyhow!("metadata unavailable"))?;
        Ok(hex::decode(v.strip_prefix("0x").context("bad metadata")?)?)
    }
    pub async fn token_at(&self, a: Address, b: B256) -> Result<TokenMetadata> {
        let decimals = self.call(a, b, "0x313ce567").await?;
        let supply = self.call(a, b, "0x18160ddd").await?;
        ensure!(
            decimals.len() == 32 && supply.len() == 32,
            "invalid ERC20 result"
        );
        Ok(TokenMetadata {
            decimals: u8::try_from(U256::from_be_slice(&decimals))?,
            supply: U256::from_be_slice(&supply),
            name: self.call(a, b, "0x06fdde03").await.ok().and_then(abi_text),
            symbol: self.call(a, b, "0x95d89b41").await.ok().and_then(abi_text),
        })
    }
}

impl AlloyProvider {
    pub async fn token_balance(
        &self,
        contract: Address,
        holder: Address,
        id: Option<U256>,
        b: B256,
    ) -> Result<U256> {
        let selector = if id.is_some() { "00fdd58e" } else { "70a08231" };
        let mut data = format!("0x{selector}{}{}", "00".repeat(12), hex::encode(holder));
        if let Some(id) = id {
            data.push_str(&hex::encode(id.to_be_bytes::<32>()));
        }
        let output = self.call(contract, b, &data).await?;
        ensure!(output.len() == 32, "invalid balanceOf");
        Ok(U256::from_be_slice(&output))
    }

    async fn check_inclusion(&self, block: B256, tx: B256) -> Result<()> {
        let receipt: Value = self
            .0
            .request("eth_getTransactionReceipt", (tx,))
            .await
            .map_err(|_| anyhow::anyhow!("receipt unavailable"))?;
        ensure!(
            hash(&receipt["blockHash"])? == block && hash(&receipt["transactionHash"])? == tx,
            "trace inclusion changed"
        );
        Ok(())
    }
    pub async fn trace_block(&self, block: B256, hashes: &[Vec<u8>]) -> Result<Vec<Value>> {
        let opts = serde_json::json!({"tracer":"callTracer","timeout":"15s"});
        match self
            .0
            .request("debug_traceBlockByHash", (block, &opts))
            .await
        {
            Ok(rows) => return Ok(rows),
            Err(e) if e.as_error_resp().is_some_and(|r| r.code == -32601) => {}
            Err(_) => anyhow::bail!("trace failed"),
        }
        let mut rows = Vec::with_capacity(hashes.len());
        for key in hashes {
            let tx = B256::try_from(key.as_slice())?;
            self.check_inclusion(block, tx).await?;
            let result: Value = self
                .0
                .request("debug_traceTransaction", (tx, &opts))
                .await
                .map_err(|_| anyhow::anyhow!("transaction trace unavailable"))?;
            self.check_inclusion(block, tx).await?;
            rows.push(serde_json::json!({"txHash":tx,"result":result}));
        }
        Ok(rows)
    }
}

impl AlloyProvider {
    pub async fn pending(&self) -> Result<Value> {
        use serde_json::json;
        let block: Value = self
            .0
            .request("eth_getBlockByNumber", ("pending", true))
            .await
            .map_err(|_| anyhow::anyhow!("pending payload unavailable"))?;
        let mut items = vec![];
        for t in array(&block["transactions"])? {
            let addr = |s: &Value| -> Result<Value> {
                if s.is_null() {
                    return Ok(Value::Null);
                }
                let a = s.as_str().context("address")?.parse::<Address>()?;
                Ok(
                    json!({"hash":a,"implementations":[],"private_tags":[],"public_tags":[],"watchlist_names":[],"name":null,"is_contract":null,"is_verified":null}),
                )
            };
            let qty = |s: &Value| -> Result<String> {
                Ok(s.as_str().context("quantity")?.parse::<U256>()?.to_string())
            };
            items.push(json!({"hash":hash(&t["hash"])?,"from":addr(&t["from"])?,"to":addr(&t["to"])?,
            "gas_limit":qty(&t["gas"])?,"gas_price":qty(&t["gasPrice"]).ok(),"nonce":num(&t["nonce"])?,
            "value":qty(&t["value"])?,"raw_input":t["input"],"timestamp":null,"block_number":null,"confirmations":0,
            "result":"pending","status":null,"position":null,"transaction_types":[],"confirmation_duration":[],"token_transfers":[],
            "fee":{"type":"maximum","value":null}}));
        }
        Ok(Value::Array(items))
    }
    pub async fn nft_uri(
        &self,
        contract: Address,
        id: U256,
        multi: bool,
        b: B256,
    ) -> Result<String> {
        let selector = if multi { "0e89341c" } else { "c87b56dd" };
        let arg = hex::encode(id.to_be_bytes::<32>());
        let data = self
            .call(contract, b, &format!("0x{selector}{arg}"))
            .await?;
        let uri = abi_string(data, 65536).context("invalid token URI")?;
        Ok(if multi {
            uri.replace("{id}", &arg)
        } else {
            uri
        })
    }
    pub async fn uncle(&self, block: B256, index: u32, expected: B256) -> Result<(i64, Value)> {
        let h: Value = self
            .0
            .request(
                "eth_getUncleByBlockHashAndIndex",
                (block, format!("{index:#x}")),
            )
            .await
            .map_err(|_| anyhow::anyhow!("uncle unavailable"))?;
        ensure!(hash(&h["hash"])? == expected, "wrong uncle hash");
        let height = i64::try_from(num(&h["number"])?)?;
        let mut item = serde_json::json!({"type":"uncle","hash":expected,"height":height,"parent_hash":h["parentHash"],
        "miner":{"hash":h["miner"],"implementations":[],"private_tags":[],"public_tags":[],"watchlist_names":[]},
        "size":num(&h["size"]).ok(),"transactions_count":0,"rewards":[],"uncles_hashes":[],"nonce":h["nonce"],
        "timestamp":num(&h["timestamp"])?});
        for (src, key) in [
            ("gasLimit", "gas_limit"),
            ("gasUsed", "gas_used"),
            ("difficulty", "difficulty"),
        ] {
            item[key] = Value::String(
                h[src]
                    .as_str()
                    .context("quantity")?
                    .parse::<U256>()?
                    .to_string(),
            );
        }
        Ok((height, item))
    }
}

impl AlloyProvider {
    pub async fn nft_metadata_at(&self, a: Address, b: B256) -> (Option<String>, Option<String>) {
        let name = self.call(a, b, "0x06fdde03").await.ok().and_then(abi_text);
        let symbol = self.call(a, b, "0x95d89b41").await.ok().and_then(abi_text);
        (name, symbol)
    }

    pub async fn native_changes(&self, block: B256, hashes: &[Vec<u8>]) -> Result<Value> {
        let opts = serde_json::json!({"tracer":"prestateTracer","timeout":"12s",
            "tracerConfig":{"diffMode":true,"disableCode":true,"disableStorage":true}});
        let result: Vec<Value> = self
            .0
            .request("debug_traceBlockByHash", (block, opts))
            .await
            .map_err(|_| anyhow::anyhow!("prestate tracer unavailable"))?;
        parse_native_changes(&result, hashes)
    }
}

fn parse_native_changes(result: &[Value], hashes: &[Vec<u8>]) -> Result<Value> {
    ensure!(result.len() == hashes.len(), "incomplete state diff");
    let mut changes = vec![];
    for (pos, (tx, expected)) in result.iter().zip(hashes).enumerate() {
        ensure!(
            hash(&tx["txHash"])?.as_slice() == expected.as_slice(),
            "diff transaction mismatch"
        );
        let pre = tx["result"]["pre"]
            .as_object()
            .context("missing prestate")?;
        let post = tx["result"]["post"]
            .as_object()
            .context("missing poststate")?;
        for addr in pre
            .keys()
            .chain(post.keys().filter(|a| !pre.contains_key(*a)))
        {
            let old = pre.get(addr);
            let new = post.get(addr);
            // In diff mode a field absent from an existing post account did not change.
            if new.is_some_and(|a| a.get("balance").is_none()) {
                continue;
            }
            let balance = |a: Option<&Value>| -> Result<U256> {
                match a.and_then(|v| v.get("balance")) {
                    Some(v) => Ok(v.as_str().context("invalid balance")?.parse()?),
                    None => Ok(U256::ZERO),
                }
            };
            let initial = balance(old)?;
            let final_value = balance(new)?;
            if initial != final_value {
                changes.push(
                    serde_json::json!({"pos":pos,"addr":hex::encode(addr.parse::<Address>()?),
                    "initial_value":initial.to_string(),"final_value":final_value.to_string()}),
                );
            }
        }
    }
    Ok(Value::Array(changes))
}

#[test]
fn validate_native_diff() {
    let address = "0x0000000000000000000000000000000000000001";
    let tx = serde_json::json!({"txHash":format!("0x{}", "01".repeat(32)),
        "result":{"pre":{(address):{"balance":format!("0x{:x}",U256::MAX)}}, "post":{}}});
    let rows = [tx];
    assert!(parse_native_changes(&rows, &[]).is_err());
    assert!(parse_native_changes(&rows, &[vec![2; 32]]).is_err());
    let parsed = parse_native_changes(&rows, &[vec![1; 32]]).unwrap();
    assert_eq!(parsed[0]["initial_value"], U256::MAX.to_string());
    assert_eq!(parsed[0]["final_value"], "0");
}
